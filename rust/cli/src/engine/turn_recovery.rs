//! Recovery heuristics for local/small models emitting text tool calls or prompt echoes.
//!
//! Migrated from `go/runtime/turn_recovery.go`.
#![allow(dead_code)]

use regex::Regex;
use std::sync::OnceLock;

pub const MAX_TEXT_TOOL_CALL_RETRIES: usize = 2;
pub const MAX_PROMPT_ECHO_RETRIES: usize = 1;
pub const PROMPT_ECHO_MAX_CHARS: usize = 240;

pub const TEXT_TOOL_CALL_DIRECTIVE: &str = "Your last reply wrote tool calls (or tool results) as text. None of them were executed and no files were changed. Do not write calls or results out as text: call the tools through function calling, and only report results you actually received.";
pub const PROMPT_ECHO_DIRECTIVE: &str = "Your last reply was an instruction, not an answer: it reads like a continuation of the prompt, and the task is not finished. Carry on with the user's request — call the tools you need. When the work is actually done, reply with what you changed and how you checked it.";

fn code_span_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```.*?(?:```|\z)|`[^`\n]*`").expect("valid code_span regex"))
}

fn text_tool_call_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)<tool_call>|<function=\w+>|\[TOOL_CALLS\]|<\|python_tag\|>|<｜tool▁calls▁begin｜>|\bdefault_api[:.]\w|^#{2,3} ?Tool Results\b|^### \[\w+\] (?:✓ Success|❌ Error)",
        )
        .expect("valid text_tool_call regex")
    })
}

fn prompt_echo_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:do not stop|don't stop|if you are (?:finished|done)|if the task is|continue (?:using|with|the task)|use (?:the )?tools|you (?:must|should) (?:continue|now)|make sure (?:to|you)|remember to)\b|\b(?:necessary actions|your final (?:response|answer)|describe your findings|continue using tools|\d+-\d+ sentences)\b",
        )
        .expect("valid prompt_echo regex")
    })
}

pub fn without_code_spans(text: &str) -> String {
    code_span_regex().replace_all(text, "").into_owned()
}

pub fn looks_like_text_tool_calls(text: &str) -> bool {
    !text.is_empty() && text_tool_call_regex().is_match(&without_code_spans(text))
}

pub fn looks_like_prompt_echo(text: &str) -> bool {
    let stripped = text.trim();
    if stripped.is_empty() || stripped.len() > PROMPT_ECHO_MAX_CHARS || stripped.contains("\n\n") {
        return false;
    }
    prompt_echo_regex().is_match(&without_code_spans(stripped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_text_tool_calls_outside_code_spans() {
        assert!(looks_like_text_tool_calls(
            "<tool_call>{\"name\":\"read_file\"}</tool_call>"
        ));
        assert!(looks_like_text_tool_calls(
            "default_api:read_file(path=\"a\")"
        ));
        assert!(!looks_like_text_tool_calls(
            "Here is an example:\n```\n<tool_call>demo</tool_call>\n```"
        ));
        assert!(!looks_like_text_tool_calls("All tests passed."));
    }

    #[test]
    fn detects_short_prompt_echo_only() {
        assert!(looks_like_prompt_echo(
            "Continue using tools to finish the task."
        ));
        assert!(!looks_like_prompt_echo(
            "First paragraph.\n\nContinue using tools."
        ));
        assert!(!looks_like_prompt_echo("Fixed the bug in main.rs."));
    }
}
