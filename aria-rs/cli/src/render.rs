//! A bounded, single-turn JSONL consumer. Rendering never executes event data.
use aria_protocol::delivery::DeliveryRef;
use serde_json::Value;
use std::borrow::Cow;
use std::io::{BufRead, Write};

pub const MAX_EVENT: usize = aria_protocol::MAX_RECORD_BYTES;
const MAX_STREAM: usize = 16 * MAX_EVENT;
const MAX_EVENTS: usize = 50_000;

/// Remove terminal control characters from display only. JSONL retains data.
fn display(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || *c == '\n' || *c == '\t')
                && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

/// CLI and TUI use the same visible report. Prefer existing host-rendered
/// text for compatibility while accepting structured-only completion events.
pub(crate) fn delivery_text(event: &Value) -> Option<Cow<'_, str>> {
    let delivery = DeliveryRef::from_completion(event)?;
    if !delivery.visible() {
        return None;
    }
    if let Some(text) = delivery.text() {
        return Some(Cow::Borrowed(text));
    }
    delivery
        .status()
        .filter(|status| !status.trim().is_empty())?;
    Some(Cow::Owned(aria_graph::delivery::render_delivery_report(
        delivery.payload(),
    )))
}

fn label(text: &str) -> String {
    display(text)
        .chars()
        .take(400)
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .collect()
}

pub struct Renderer {
    jsonl: bool,
    started: bool,
    completed: Option<bool>,
    events: usize,
    bytes: usize,
    answer_bytes: usize,
    // The gateway's final response contains tokens from all provider rounds.
    streamed: String,
    line_open: bool,
    tool_ok_count: usize,
    tool_fail_count: usize,
    changed_files: Vec<String>,
    artifacts: Vec<String>,
}

impl Renderer {
    pub fn new(jsonl: bool) -> Self {
        Self {
            jsonl,
            started: false,
            completed: None,
            events: 0,
            bytes: 0,
            answer_bytes: 0,
            streamed: String::new(),
            line_open: false,
            tool_ok_count: 0,
            tool_fail_count: 0,
            changed_files: Vec::new(),
            artifacts: Vec::new(),
        }
    }

    fn line_end(&mut self, out: &mut impl Write) -> Result<(), String> {
        if self.line_open {
            writeln!(out).map_err(|e| format!("Writing answer: {e}"))?;
            out.flush().map_err(|e| e.to_string())?;
            self.line_open = false;
        }
        Ok(())
    }

    fn text(&mut self, text: &str, out: &mut impl Write) -> Result<(), String> {
        let text = display(text);
        if !text.is_empty() {
            write!(out, "{text}").map_err(|e| format!("Writing answer: {e}"))?;
            out.flush().map_err(|e| e.to_string())?;
            self.line_open = !text.ends_with('\n');
        }
        Ok(())
    }

    pub fn consume(
        &mut self,
        bytes: &[u8],
        out: &mut impl Write,
        diagnostics: &mut impl Write,
    ) -> Result<(), String> {
        self.events += 1;
        self.bytes = self.bytes.saturating_add(bytes.len());
        if bytes.len() > MAX_EVENT || self.bytes > MAX_STREAM || self.events > MAX_EVENTS {
            return Err("Event stream exceeds its size or record limit".into());
        }
        let event: Value = serde_json::from_slice(bytes)
            .map_err(|_| "Invalid UTF-8 JSON event (worker stdout must contain JSONL only)")?;
        let kind = event["type"]
            .as_str()
            .ok_or("Event requires a string type")?;
        if self.completed.is_some() {
            return Err("Event after turn.completed".into());
        }
        if !self.started && kind != "turn.started" {
            return Err("Event stream must begin with turn.started".into());
        }
        // Validate before emitting anything from this record, including JSONL.
        match kind {
            "turn.started" => {
                if self.started || !event["model"].is_string() || !event["prompt"].is_string() {
                    return Err("Invalid or duplicate turn.started".into());
                }
                self.started = true;
            }
            "answer.delta" => {
                let text = event["text"].as_str().ok_or("answer.delta requires text")?;
                self.answer_bytes = self.answer_bytes.saturating_add(text.len());
                if self.answer_bytes > MAX_EVENT {
                    return Err("Accumulated answer exceeds 1 MiB".into());
                }
            }
            "turn.status" => {
                if !event["state"].is_string() || !event["message"].is_string() {
                    return Err("turn.status requires state and message".into());
                }
            }
            "rate_limit.aborted" => {
                if !event["message"].is_string() {
                    return Err("rate_limit.aborted requires message".into());
                }
            }
            "mcp.progress" | "tool.progress" => {
                if event["tool"].as_str().is_none_or(str::is_empty)
                    || !event["progress"].is_number()
                {
                    return Err("Invalid progress event".into());
                }
            }
            "tool.started" | "tool.completed" => {
                if event["tool"].as_str().is_none_or(str::is_empty)
                    || (kind == "tool.started" && !event["params"].is_object())
                    || (kind == "tool.completed" && !event["success"].is_boolean())
                {
                    return Err("Invalid tool event".into());
                }
            }
            "turn.completed" => {
                let success = event["success"]
                    .as_bool()
                    .ok_or("turn.completed requires boolean success")?;
                if !event["response"].is_string() {
                    return Err("turn.completed requires response text".into());
                }
                if success && event.pointer("/acceptance/verified") == Some(&Value::Bool(false)) {
                    return Err("Successful turn has failed acceptance checks".into());
                }
                self.completed = Some(success);
            }
            _ => return Err(format!("Unsupported event type: {}", label(kind))),
        }
        if self.jsonl {
            writeln!(out, "{event}").map_err(|e| format!("Writing event: {e}"))?;
            out.flush().map_err(|e| e.to_string())?;
            return Ok(());
        }
        match kind {
            "turn.started" => {
                writeln!(
                    diagnostics,
                    "[Aria] {}",
                    label(event["model"].as_str().unwrap())
                )
                .map_err(|e| e.to_string())?;
            }
            "answer.delta" => {
                let text = event["text"].as_str().unwrap();
                self.streamed.push_str(text);
                self.text(text, out)?;
            }
            "turn.status" => {
                self.line_end(out)?;
                writeln!(
                    diagnostics,
                    "[{}] {}",
                    label(event["state"].as_str().unwrap()),
                    label(event["message"].as_str().unwrap())
                )
                .map_err(|e| e.to_string())?;
            }
            "rate_limit.aborted" => {
                self.line_end(out)?;
                writeln!(
                    diagnostics,
                    "[rate-limit] {}",
                    event["message"].as_str().unwrap_or("")
                )
                .map_err(|e| e.to_string())?;
            }
            "mcp.progress" | "tool.progress" => {
                self.line_end(out)?;
                let tool_name = label(event["tool"].as_str().unwrap_or("mcp"));
                let progress = event["progress"].as_f64().unwrap_or(0.0);
                let total = event["total"].as_f64();
                let pct = event["percent"].as_u64().or_else(|| {
                    total
                        .filter(|t| *t > 0.0 && t.is_finite())
                        .map(|t| ((progress / t) * 100.0).round().clamp(0.0, 100.0) as u64)
                });
                let metric = match (pct, total) {
                    (Some(p), Some(t)) => format!("{p}% ({progress:.0}/{t:.0})"),
                    (Some(p), None) => format!("{p}%"),
                    (None, Some(t)) => format!("{progress:.0}/{t:.0}"),
                    (None, None) => format!("{progress:.0}"),
                };
                let msg = event["message"]
                    .as_str()
                    .map(label)
                    .filter(|s| !s.is_empty());
                if let Some(msg) = msg {
                    writeln!(diagnostics, "[progress] {tool_name} {metric}: {msg}")
                        .map_err(|e| e.to_string())?;
                } else {
                    writeln!(diagnostics, "[progress] {tool_name} {metric}")
                        .map_err(|e| e.to_string())?;
                }
            }
            "tool.started" | "tool.completed" => {
                self.line_end(out)?;
                let tool_name = event["tool"].as_str().unwrap();
                let status = if kind == "tool.started" {
                    "running"
                } else if event["success"] == true {
                    self.tool_ok_count += 1;
                    "ok"
                } else {
                    self.tool_fail_count += 1;
                    "failed"
                };
                let target_path = event["path"]
                    .as_str()
                    .or_else(|| event.pointer("/params/path").and_then(Value::as_str))
                    .or_else(|| event.pointer("/params/output_path").and_then(Value::as_str))
                    .or_else(|| event.pointer("/result/output_path").and_then(Value::as_str))
                    .or_else(|| event.pointer("/result/path").and_then(Value::as_str))
                    .filter(|s| !s.is_empty());

                if kind == "tool.completed" && event["success"] == true {
                    if let Some(p) = target_path {
                        let p_clean = label(p);
                        if tool_name.contains("export")
                            || tool_name.contains("doc_build")
                            || tool_name.contains("report")
                        {
                            if !self.artifacts.contains(&p_clean) {
                                self.artifacts.push(p_clean);
                            }
                        } else if (tool_name.contains("edit")
                            || tool_name.contains("write")
                            || tool_name.contains("patch"))
                            && !self.changed_files.contains(&p_clean)
                        {
                            self.changed_files.push(p_clean);
                        }
                    }
                }

                let diff_badge = match (
                    event["lines_added"].as_u64(),
                    event["lines_removed"].as_u64(),
                ) {
                    (Some(add), Some(rem)) => format!(" (+{add}/-{rem})"),
                    _ => event["diff_summary"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" ({})", label(s)))
                        .unwrap_or_default(),
                };
                let target_suffix = target_path
                    .map(|p| format!(" -> {}", label(p)))
                    .unwrap_or_default();
                let error = event["error"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(": {}", label(s)))
                    .unwrap_or_default();
                writeln!(
                    diagnostics,
                    "[{status}] {}{target_suffix}{diff_badge}{error}",
                    label(tool_name)
                )
                .map_err(|e| e.to_string())?;
            }
            "turn.completed" => {
                let response = event["response"].as_str().unwrap();
                if let Some(tail) = response.strip_prefix(&self.streamed) {
                    self.text(tail, out)?;
                } else {
                    // A retry or acceptance repair can replace earlier streamed
                    // prose. Preserve it as progress and label the final answer.
                    self.line_end(out)?;
                    writeln!(diagnostics, "[final response]").map_err(|e| e.to_string())?;
                    self.text(response, out)?;
                }
                self.line_end(out)?;
                if self.completed == Some(false) {
                    let error = event["error"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Turn failed");
                    writeln!(diagnostics, "[failed] {}", label(error))
                        .map_err(|e| e.to_string())?;
                } else if self.tool_ok_count > 0 || self.tool_fail_count > 0 {
                    writeln!(
                        diagnostics,
                        "[summary] tools: {} ok, {} failed",
                        self.tool_ok_count, self.tool_fail_count
                    )
                    .map_err(|e| e.to_string())?;
                    if !self.changed_files.is_empty() {
                        writeln!(diagnostics, "[files] {}", self.changed_files.join(", "))
                            .map_err(|e| e.to_string())?;
                    }
                    if !self.artifacts.is_empty() {
                        writeln!(diagnostics, "[artifacts] {}", self.artifacts.join(", "))
                            .map_err(|e| e.to_string())?;
                    }
                }
                if let Some(report) = delivery_text(&event) {
                    let safe = display(&report);
                    let mut end = safe.len().min(262_144);
                    while !safe.is_char_boundary(end) {
                        end -= 1;
                    }
                    writeln!(diagnostics, "{}", &safe[..end]).map_err(|e| e.to_string())?;
                }
            }
            _ => unreachable!(),
        }
        diagnostics.flush().map_err(|e| e.to_string())
    }

    pub fn finish(&mut self, out: &mut impl Write) -> Result<i32, String> {
        self.line_end(out)?;
        self.completed
            .map(|success| if success { 0 } else { 1 })
            .ok_or_else(|| "Incomplete event stream: missing turn.completed".into())
    }
}

/// Do not allocate an unbounded line when a worker or replay file is corrupt.
pub fn read_event(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>, String> {
    aria_protocol::read_record(reader)
}

pub fn replay(reader: &mut impl BufRead, jsonl: bool) -> Result<i32, String> {
    let mut renderer = Renderer::new(jsonl);
    let mut out = std::io::stdout().lock();
    let mut diagnostics = std::io::stderr().lock();
    while let Some(bytes) = read_event(reader)? {
        renderer.consume(&bytes, &mut out, &mut diagnostics)?;
    }
    renderer.finish(&mut out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(events: &[Value], jsonl: bool) -> (Result<i32, String>, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut renderer = Renderer::new(jsonl);
        let result = events
            .iter()
            .try_for_each(|e| renderer.consume(e.to_string().as_bytes(), &mut out, &mut err))
            .and_then(|()| renderer.finish(&mut out));
        (
            result,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
    fn start() -> Value {
        json!({"type":"turn.started","prompt":"hi","model":"google/gemini"})
    }
    fn end(response: &str) -> Value {
        json!({"type":"turn.completed","success":true,"response":response})
    }

    #[test]
    fn visible_text_is_streamed_once_and_control_sequences_are_inert() {
        let (result, out, err) = run(
            &[
                start(),
                json!({"type":"answer.delta","text":"你好\n```rust\n"}),
                json!({"type":"answer.delta","text":"fn main() {}\n```\u{1b}[2J"}),
                end("你好\n```rust\nfn main() {}\n```\u{1b}[2J\n"),
            ],
            false,
        );
        assert_eq!(result.unwrap(), 0);
        assert_eq!(out, "你好\n```rust\nfn main() {}\n```[2J\n");
        assert!(!err.contains("hi"));
    }
    #[test]
    fn repairs_and_failed_turns_are_visible() {
        let mut end = end("corrected");
        end["success"] = json!(false);
        end["error"] = json!("checks_failed");
        let (result, out, err) = run(
            &[start(), json!({"type":"answer.delta","text":"draft"}), end],
            false,
        );
        assert_eq!(result.unwrap(), 1);
        assert_eq!(out, "draft\ncorrected\n");
        assert!(err.contains("[final response]"));
        assert!(err.contains("checks_failed"));
    }
    #[test]
    fn accumulated_multiround_response_is_not_printed_twice() {
        let (result, out, err) = run(
            &[
                start(),
                json!({"type":"answer.delta","text":"Inspecting"}),
                json!({"type":"tool.started","tool":"read_file","params":{"path":"main.py"}}),
                json!({"type":"tool.completed","tool":"read_file","success":true}),
                json!({"type":"answer.delta","text":"Fixed"}),
                end("InspectingFixed"),
            ],
            false,
        );
        assert_eq!(result.unwrap(), 0);
        assert_eq!(out, "Inspecting\nFixed\n");
        assert!(err.contains("[running] read_file"));
        assert!(!err.contains("[final response]"));
    }
    #[test]
    fn machine_output_preserves_fields_and_has_no_terminal_chrome() {
        let events = [
            start(),
            json!({"type":"answer.delta","text":"中文\u{1b}","extra":1}),
            end("中文\u{1b}"),
        ];
        let (result, out, err) = run(&events, true);
        assert_eq!(result.unwrap(), 0);
        assert!(err.is_empty());
        assert_eq!(
            out.lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap())
                .collect::<Vec<_>>(),
            events
        );
    }
    #[test]
    fn shared_delivery_is_visible_without_changing_stdout_or_jsonl() {
        let mut end: Value = serde_json::from_str(include_str!(
            "../../../contracts/fixtures/delivery-report.v1.json"
        ))
        .unwrap();
        let events = [start(), end.clone()];
        let (status, out, err) = run(&events, false);
        assert_eq!(status.unwrap(), 0);
        assert_eq!(out, "Drafted the check.\n");
        for part in [
            "src/model.rs",
            "current workspace state not verified",
            "not run: cargo test --doc",
            "L1 low · Local test",
            "Outside the approved scope",
        ] {
            assert!(err.contains(part), "missing {part} in {err}");
        }

        let (_, jsonl, err) = run(&events, true);
        assert!(err.is_empty());
        assert_eq!(
            serde_json::from_str::<Value>(jsonl.lines().last().unwrap()).unwrap(),
            end
        );

        end["delivery"]["text"] = json!("Legacy summary\u{1b}");
        let (_, _, err) = run(&[start(), end.clone()], false);
        assert_eq!(err, "[Aria] google/gemini\nLegacy summary\n");
        end["delivery"]["show"] = json!(false);
        let (_, _, err) = run(&[start(), end], false);
        assert_eq!(err, "[Aria] google/gemini\n");
    }

    #[test]
    fn rejects_truncated_polluted_or_out_of_order_protocol() {
        for events in [
            vec![],
            vec![start()],
            vec![end("bad")],
            vec![start(), start()],
            vec![start(), json!({"type":"answer.delta","text":1})],
            vec![start(), json!({"type":"unknown"})],
            vec![start(), end("ok"), end("extra")],
            vec![
                start(),
                json!({"type":"turn.completed","success":true,"response":"bad","acceptance":{"verified":false}}),
            ],
        ] {
            assert!(run(&events, false).0.is_err());
        }
        assert!(read_event(&mut std::io::Cursor::new(vec![b'x'; MAX_EVENT + 1])).is_err());
        assert!(Renderer::new(false)
            .consume(b"not json\n", &mut Vec::new(), &mut Vec::new())
            .is_err());
    }

    #[test]
    fn renders_compact_diff_badges_and_turn_delivery_summary() {
        let events = [
            start(),
            json!({
                "type": "tool.started",
                "tool": "edit_file",
                "params": {"path": "src/lib.rs"}
            }),
            json!({
                "type": "tool.completed",
                "tool": "edit_file",
                "success": true,
                "path": "src/lib.rs",
                "lines_added": 12,
                "lines_removed": 3
            }),
            json!({
                "type": "tool.completed",
                "tool": "export_xlsx",
                "success": true,
                "path": "out/model.xlsx"
            }),
            end("Done."),
        ];
        let (result, out, err) = run(&events, false);
        assert_eq!(result.unwrap(), 0);
        assert_eq!(out, "Done.\n");
        assert!(err.contains("[ok] edit_file -> src/lib.rs (+12/-3)"));
        assert!(err.contains("[summary] tools: 2 ok, 0 failed"));
        assert!(err.contains("[files] src/lib.rs"));
        assert!(err.contains("[artifacts] out/model.xlsx"));
    }

    #[test]
    fn renders_mcp_progress_events_in_human_and_jsonl_modes() {
        let events = vec![
            start(),
            json!({
                "type": "mcp.progress",
                "server": "docs",
                "tool": "mcp__docs__index",
                "progress_token": "aria-progress-1",
                "progress": 5,
                "total": 10,
                "percent": 50,
                "message": "Indexing files"
            }),
            end("Indexed."),
        ];
        let (res_human, out_human, err_human) = run(&events, false);
        assert_eq!(res_human.unwrap(), 0);
        assert_eq!(out_human, "Indexed.\n");
        assert!(err_human.contains("[progress] mcp__docs__index 50% (5/10): Indexing files"));

        let (res_jsonl, out_jsonl, _) = run(&events, true);
        assert_eq!(res_jsonl.unwrap(), 0);
        assert!(out_jsonl.contains(r#""type":"mcp.progress""#));
        assert!(out_jsonl.contains(r#""tool":"mcp__docs__index""#));

        let invalid = vec![
            start(),
            json!({
                "type": "mcp.progress",
                "tool": "mcp__docs__index"
            }),
            end("done"),
        ];
        let (res_bad, _, _) = run(&invalid, false);
        assert!(res_bad.is_err());
    }
}
