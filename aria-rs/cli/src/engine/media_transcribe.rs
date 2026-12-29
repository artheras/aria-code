#![allow(dead_code)]

//! Local speech/video transcription via `whisper.cpp` (`whisper-cli`).
//!
//! Ported from `go/runtime/media_transcribe.go`. Resolves local `whisper-cli`
//! / `whisper-cpp` binaries and `ggml-<size>.bin` models, validates model size
//! and ISO language codes, and parses `whisper.cpp -oj` JSON transcripts.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

fn model_size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(tiny|base|small|medium|large(-v[1-3])?(-turbo)?)(\.en)?$")
            .expect("valid regex")
    })
}

fn language_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]{2,3}$").expect("valid regex"))
}

pub fn validate_model_size(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let size = if trimmed.is_empty() { "base" } else { trimmed };
    if !model_size_re().is_match(size) {
        return Err(
            "model_size must be tiny, base, small, medium or large (optionally -v3, -turbo or .en)"
                .to_string(),
        );
    }
    Ok(size.to_string())
}

pub fn validate_language(raw: &str) -> Result<String, String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Ok("auto".to_string());
    }
    if !language_re().is_match(&lower) {
        return Err("language must be an ISO code such as en or zh; omit it to detect".to_string());
    }
    Ok(lower)
}

pub fn whisper_binary() -> Result<PathBuf, String> {
    if let Ok(configured) = env::var("ARIA_WHISPER_BIN") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("ARIA_WHISPER_BIN is not a file: {trimmed}"));
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for name in ["whisper-cli", "whisper-cpp"] {
            for dir in env::split_paths(&path_var) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
                #[cfg(windows)]
                {
                    let exe = dir.join(format!("{name}.exe"));
                    if exe.is_file() {
                        return Ok(exe);
                    }
                }
            }
        }
    }
    Err("no whisper.cpp command found: install whisper.cpp (it provides whisper-cli; e.g. `brew install whisper-cpp`) or set ARIA_WHISPER_BIN".to_string())
}

pub fn whisper_model(size: &str, state_root: Option<&Path>) -> Result<PathBuf, String> {
    if let Ok(configured) = env::var("ARIA_WHISPER_MODEL") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("ARIA_WHISPER_MODEL is not a file: {trimmed}"));
        }
    }
    let name = format!("ggml-{size}.bin");
    let mut dirs = Vec::new();
    if let Some(root) = state_root {
        dirs.push(root.join("models").join("whisper"));
    }
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        let h = PathBuf::from(home);
        dirs.push(h.join(".cache").join("whisper.cpp"));
        dirs.push(h.join(".local").join("share").join("whisper.cpp"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/share/whisper-cpp"));
    dirs.push(PathBuf::from("/usr/local/share/whisper-cpp"));

    for dir in &dirs {
        let candidate = dir.join(&name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let first_dir = dirs
        .first()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "~/.cache/whisper.cpp".to_string());
    Err(format!(
        "no whisper.cpp model {name}: download it from https://huggingface.co/ggerganov/whisper.cpp into {first_dir}, or set ARIA_WHISPER_MODEL"
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptOutput {
    pub language: String,
    pub segments: Vec<TranscriptSegment>,
    pub text: String,
    pub model: String,
}

impl TranscriptOutput {
    pub fn to_json(&self) -> Value {
        let segs: Vec<Value> = self
            .segments
            .iter()
            .map(|s| json!({"start": s.start, "end": s.end, "text": s.text}))
            .collect();
        json!({
            "success": true,
            "language": self.language,
            "segments": segs,
            "text": self.text,
            "model": self.model,
        })
    }
}

/// Parses `whisper.cpp -oj` JSON output into structured timed segments and
/// full transcript text.
pub fn parse_whisper_json(
    raw_json: &str,
    requested_language: &str,
    model_filename: &str,
) -> Result<TranscriptOutput, String> {
    let val: Value = serde_json::from_str(raw_json)
        .map_err(|_| "whisper.cpp wrote an unreadable transcript".to_string())?;
    let mut segments = Vec::new();
    let mut full_text = Vec::new();

    if let Some(items) = val.get("transcription").and_then(Value::as_array) {
        for item in items {
            let line = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if line.is_empty() {
                continue;
            }
            let from_ms = item
                .get("offsets")
                .and_then(|o| o.get("from"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let to_ms = item
                .get("offsets")
                .and_then(|o| o.get("to"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            segments.push(TranscriptSegment {
                start: from_ms as f64 / 1000.0,
                end: to_ms as f64 / 1000.0,
                text: line.to_string(),
            });
            full_text.push(line.to_string());
        }
    }

    let mut detected = val
        .get("result")
        .and_then(|r| r.get("language"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if detected.is_empty() && requested_language != "auto" {
        detected = requested_language.to_string();
    }

    Ok(TranscriptOutput {
        language: detected,
        segments,
        text: full_text.join(" "),
        model: model_filename.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_model_size_and_language() {
        assert_eq!(validate_model_size("").unwrap(), "base");
        assert_eq!(
            validate_model_size("large-v3-turbo").unwrap(),
            "large-v3-turbo"
        );
        assert!(validate_model_size("giant-v9").is_err());

        assert_eq!(validate_language("").unwrap(), "auto");
        assert_eq!(validate_language("ZH").unwrap(), "zh");
        assert!(validate_language("english").is_err());
    }

    #[test]
    fn parses_whisper_json_segments() {
        let raw = r#"{
            "result": {"language": "en"},
            "transcription": [
                {"offsets": {"from": 0, "to": 1500}, "text": " Hello world. "},
                {"offsets": {"from": 1500, "to": 3200}, "text": "  "},
                {"offsets": {"from": 3200, "to": 5000}, "text": "Testing whisper."}
            ]
        }"#;
        let out = parse_whisper_json(raw, "auto", "ggml-base.bin").expect("parsed");
        assert_eq!(out.language, "en");
        assert_eq!(out.segments.len(), 2);
        assert_eq!(out.text, "Hello world. Testing whisper.");
        assert_eq!(out.segments[1].start, 3.2);
    }
}
