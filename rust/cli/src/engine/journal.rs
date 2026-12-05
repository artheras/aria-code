//! Private, bounded, atomically checkpointed tool-batch records. No automatic replay.
use crate::{state, storage};
use aria_core::{
    journal::{BatchLedger, BatchStatus, CallState},
    ToolCall,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Journal {
    path: PathBuf,
    _lock: storage::StateLock,
    ledger: BatchLedger,
    record: Value,
}

fn digest(value: &Value) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).map_err(|e| e.to_string())?)
    ))
}
fn directory(workspace: &Path) -> PathBuf {
    workspace.join(".aria/executions")
}

impl Journal {
    pub fn begin(workspace: &Path, calls: &[ToolCall]) -> Result<Self, String> {
        let ledger = BatchLedger::new(calls.len())?;
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        let id = format!(
            "exec-{:x}-{:x}-{:x}",
            now.as_nanos(),
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let path = directory(workspace).join(format!("{id}.json"));
        let lock = storage::StateLock::acquire(&path)?;
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err("Execution journal ID already exists".into());
        }
        let mut tools = Vec::with_capacity(calls.len());
        for (index, call) in calls.iter().enumerate() {
            tools.push(
                json!({"index":index,"name":call.name,"arguments_sha256":digest(&call.arguments)?}),
            );
        }
        let record = json!({"schema_version":1,"kind":"tool_batch","id":id,"created_at_epoch_ms":now.as_millis().to_string(),"tools":tools});
        let mut journal = Self {
            path,
            _lock: lock,
            ledger,
            record,
        };
        journal.checkpoint()?;
        Ok(journal)
    }

    fn checkpoint(&mut self) -> Result<(), String> {
        self.record["status"] = json!(self.ledger.status().as_str());
        for (index, state) in self.ledger.calls().iter().enumerate() {
            self.record["tools"][index]["state"] = json!(state.as_str());
        }
        let bytes = serde_json::to_vec_pretty(&self.record).map_err(|e| e.to_string())?;
        storage::write_private(&self.path, &bytes, state::MAX_STATE)
            .map_err(|e| format!("Execution journal checkpoint failed: {e}"))
    }

    pub fn transition(
        &mut self,
        index: usize,
        next: CallState,
        result: Option<&Value>,
    ) -> Result<(), String> {
        let needs_result = matches!(next, CallState::Completed | CallState::Blocked);
        if needs_result != result.is_some() {
            return Err("Execution result checkpoint does not match its transition".into());
        }
        self.ledger.transition(index, next)?;
        if let Some(result) = result {
            self.record["tools"][index]["result_sha256"] = json!(digest(result)?);
            self.record["tools"][index]["succeeded"] =
                json!(aria_core::tool_loop::command_outcome(result).1);
        }
        self.checkpoint()
    }

    pub fn finish(&mut self, status: BatchStatus) -> Result<(), String> {
        self.ledger.finish(status)?;
        self.checkpoint()
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        if self.ledger.status() == BatchStatus::Running {
            let _ = self.finish(BatchStatus::Interrupted);
        }
    }
}

pub fn show(workspace: &Path, id: &str) -> Result<Value, String> {
    aria_session::validate_id(id)?;
    let path = directory(workspace).join(format!("{id}.json"));
    let owner = storage::StateLock::observe(&path);
    let mut value = state::read_json(&path, state::MAX_STATE)?;
    if value["schema_version"] != 1 || value["kind"] != "tool_batch" || value["id"] != id {
        return Err("Invalid execution journal envelope".into());
    }
    if !value["created_at_epoch_ms"]
        .as_str()
        .is_some_and(|s| s.parse::<u128>().is_ok())
    {
        return Err("Invalid execution timestamp".into());
    }
    let status = BatchStatus::parse(value["status"].as_str().ok_or("Missing execution status")?)?;
    let tools = value["tools"]
        .as_array_mut()
        .ok_or("Execution tools must be an array")?;
    if tools.is_empty() || tools.len() > aria_core::journal::MAX_CALLS {
        return Err("Invalid execution tool count".into());
    }
    let mut unresolved = 0;
    let mut failed_results = 0;
    for (index, tool) in tools.iter_mut().enumerate() {
        if tool["index"].as_u64() != Some(index as u64) || !tool["name"].is_string() {
            return Err("Invalid execution tool entry".into());
        }
        let valid_digest = |value: &Value| {
            value
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        };
        if !valid_digest(&tool["arguments_sha256"]) {
            return Err("Invalid execution argument fingerprint".into());
        }
        let state = CallState::parse(
            tool["state"]
                .as_str()
                .ok_or("Missing execution call state")?,
        )?;
        if matches!(state, CallState::Completed | CallState::Blocked)
            && (!valid_digest(&tool["result_sha256"]) || !tool["succeeded"].is_boolean())
        {
            return Err("Execution result checkpoint is missing".into());
        }
        if matches!(state, CallState::Completed | CallState::Blocked) && tool["succeeded"] == false
        {
            failed_results += 1;
        }
        if matches!(state, CallState::Started | CallState::Preflight) {
            unresolved += 1;
        }
        if status == BatchStatus::Completed
            && !matches!(state, CallState::Completed | CallState::Blocked)
        {
            return Err("Completed execution has unresolved calls".into());
        }
        tool["outcome"] = json!(state.outcome());
    }
    let owner_absent = matches!(owner, storage::LockObservation::Available { .. });
    value["inspection"] = json!({"unfinished":matches!(status,BatchStatus::Running | BatchStatus::Interrupted),"may_be_active":status==BatchStatus::Running && !owner_absent,"owner_lock":owner.as_str(),"running_without_owner":status==BatchStatus::Running && owner_absent,"requires_review":status!=BatchStatus::Completed || unresolved>0 || failed_results>0,"unknown_outcomes":unresolved,"failed_results":failed_results,"replay_policy":"manual_review"});
    Ok(value)
}

pub fn list(workspace: &Path) -> Result<Value, String> {
    let root = directory(workspace);
    if !root.try_exists().map_err(|e| e.to_string())? {
        return Ok(json!({"executions":[],"skipped":0,"truncated":false}));
    }
    let mut rows = Vec::new();
    let mut skipped = 0;
    let mut truncated = false;
    for (index, entry) in fs::read_dir(root).map_err(|e| e.to_string())?.enumerate() {
        if index >= 10_000 {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            skipped += 1;
            continue;
        };
        match show(workspace,id) {
            Ok(value) => rows.push(json!({"id":id,"status":value["status"],"created_at_epoch_ms":value["created_at_epoch_ms"],"calls":value["tools"].as_array().map_or(0,Vec::len),"inspection":value["inspection"]})),
            Err(_) => skipped+=1,
        }
    }
    rows.sort_by(|a, b| {
        let timestamp = |value: &Value| {
            value["created_at_epoch_ms"]
                .as_str()
                .and_then(|s| s.parse::<u128>().ok())
                .unwrap_or_default()
        };
        timestamp(b)
            .cmp(&timestamp(a))
            .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
    });
    if rows.len() > 100 {
        rows.truncate(100);
        truncated = true;
    }
    Ok(json!({"executions":rows,"skipped":skipped,"truncated":truncated}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_journal_ownership_is_derived_without_rewriting_the_record() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::begin(
            dir.path(),
            &[ToolCall {
                name: "write_file".into(),
                arguments: json!({"path":"a"}),
            }],
        )
        .unwrap();
        let id = journal.record["id"].as_str().unwrap().to_owned();
        let path = journal.path.clone();
        let raw = fs::read(&path).unwrap();
        let view = show(dir.path(), &id).unwrap();
        assert_eq!(view["inspection"]["owner_lock"], "held");
        assert_eq!(view["inspection"]["may_be_active"], true);
        assert_eq!(view["inspection"]["running_without_owner"], false);
        assert_eq!(fs::read(&path).unwrap(), raw);
        drop(journal);
        let raw = fs::read(&path).unwrap();
        let view = show(dir.path(), &id).unwrap();
        assert_eq!(view["status"], "interrupted");
        assert_eq!(view["inspection"]["owner_lock"], "available");
        assert_eq!(view["inspection"]["may_be_active"], false);
        assert_eq!(view["inspection"]["requires_review"], true);
        assert_eq!(fs::read(&path).unwrap(), raw);
    }

    #[test]
    fn checkpoints_are_private_unique_and_do_not_store_raw_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let calls = [ToolCall {
            name: "write_file".into(),
            arguments: json!({"path":"a.txt","content":"SECRET_ARGUMENT"}),
        }];
        let mut journal = Journal::begin(dir.path(), &calls).unwrap();
        journal.transition(0, CallState::Preflight, None).unwrap();
        journal.transition(0, CallState::Started, None).unwrap();
        journal
            .transition(
                0,
                CallState::Completed,
                Some(&json!({"ok":true,"content":"SECRET_OUTPUT"})),
            )
            .unwrap();
        journal.finish(BatchStatus::Completed).unwrap();
        let bytes = fs::read_to_string(&journal.path).unwrap();
        assert!(!bytes.contains("SECRET_ARGUMENT"));
        assert!(!bytes.contains("SECRET_OUTPUT"));
        let view = show(dir.path(), journal.record["id"].as_str().unwrap()).unwrap();
        assert_eq!(view["tools"][0]["outcome"], "result_recorded");
        assert_eq!(view["tools"][0]["succeeded"], true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&journal.path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let other = Journal::begin(dir.path(), &calls).unwrap();
        assert_ne!(other.path, journal.path);
    }

    #[test]
    fn a_recorded_failed_check_is_not_reported_as_success() {
        let dir = tempfile::tempdir().unwrap();
        let calls = [ToolCall {
            name: "verify_workspace".into(),
            arguments: json!({"command":"private command"}),
        }];
        let mut journal = Journal::begin(dir.path(), &calls).unwrap();
        journal.transition(0, CallState::Preflight, None).unwrap();
        journal.transition(0, CallState::Started, None).unwrap();
        assert!(journal.transition(0, CallState::Completed, None).is_err());
        journal
            .transition(
                0,
                CallState::Completed,
                Some(&json!({"ok":true,"data":{"passed":false,"exit_code":1}})),
            )
            .unwrap();
        journal.finish(BatchStatus::Completed).unwrap();
        let value = show(dir.path(), journal.record["id"].as_str().unwrap()).unwrap();
        assert_eq!(value["tools"][0]["succeeded"], false);
        assert_eq!(value["inspection"]["failed_results"], 1);
        assert_eq!(value["inspection"]["requires_review"], true);
    }

    #[test]
    fn interrupted_in_memory_scope_is_not_falsely_completed_or_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let calls = [ToolCall {
            name: "run_command".into(),
            arguments: json!({"command":"private command"}),
        }];
        let id;
        {
            let mut journal = Journal::begin(dir.path(), &calls).unwrap();
            id = journal.record["id"].as_str().unwrap().to_owned();
            journal.transition(0, CallState::Preflight, None).unwrap();
            journal.transition(0, CallState::Started, None).unwrap();
        }
        let path = directory(dir.path()).join(format!("{id}.json"));
        let before = fs::read(&path).unwrap();
        let value = show(dir.path(), &id).unwrap();
        assert_eq!(value["status"], "interrupted");
        assert_eq!(value["tools"][0]["outcome"], "unknown");
        assert_eq!(value["inspection"]["replay_policy"], "manual_review");
        assert_eq!(before, fs::read(path).unwrap());
    }

    #[test]
    fn malformed_and_oversized_records_are_rejected_without_modification() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(directory(dir.path())).unwrap();
        let path = directory(dir.path()).join("bad.json");
        for raw in ["{partial".to_owned(), json!({"schema_version":1,"kind":"tool_batch","id":"bad","status":"completed","created_at_epoch_ms":"123","tools":[{"index":0,"name":"write_file","state":"completed","arguments_sha256":"a".repeat(64)}]}).to_string(), "x".repeat(state::MAX_STATE as usize+1)] {
            fs::write(&path,&raw).unwrap();
            assert!(show(dir.path(),"bad").is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(),raw);
        }
        assert!(show(dir.path(), "../bad").is_err());
        assert_eq!(list(dir.path()).unwrap()["skipped"], 1);
    }
}
