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
pub const REPEATED_TOOL_CALL_DIRECTIVE: &str = "You called the same tool with identical arguments repeatedly without making progress. Do not repeat it again: inspect the previous result, try a different approach, or summarize what is blocked.";

/// Core coding tools retained when a small local model runs under the lite
/// schema profile, cutting prompt overhead and preventing tool-choice drift.
pub const LITE_CORE_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "list_files",
    "search_code",
    "run_command",
    "repo_map",
];

/// Return true for compact local models (e.g. `1.5b`, `2b`, `3b`, `4b`, `7b`, `8b`)
/// that respond faster and more reliably with a smaller tool schema set.
pub fn should_use_lite_tool_profile(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    let size_re = regex::Regex::new(r"(?:^|[:\-_/@])(?:0?\.\d+|1(?:\.\d+)?|[2-8])b(?:$|[:\-_/])")
        .expect("valid size regex");
    size_re.is_match(&low)
}

/// Filter a list of tool names down to `LITE_CORE_TOOLS` when lite mode is active.
pub fn filter_tools_for_model<'a>(model: &str, tools: &'a [&'a str]) -> Vec<&'a str> {
    if !should_use_lite_tool_profile(model) {
        return tools.to_vec();
    }
    tools
        .iter()
        .copied()
        .filter(|name| LITE_CORE_TOOLS.contains(name))
        .collect()
}

/// Tracks repeated identical `(tool, args)` calls inside a single turn.
#[derive(Debug, Default)]
pub struct RepeatCallGuard {
    last_key: String,
    streak: usize,
    max_repeats: usize,
}

impl RepeatCallGuard {
    pub fn new(max_repeats: usize) -> Self {
        Self {
            last_key: String::new(),
            streak: 0,
            max_repeats: max_repeats.max(1),
        }
    }

    /// Record a call; returns `true` when the identical call has exceeded `max_repeats`.
    pub fn record(&mut self, tool: &str, canonical_args: &str) -> bool {
        let key = format!("{tool}\n{}", canonical_args.trim());
        if key == self.last_key {
            self.streak += 1;
        } else {
            self.last_key = key;
            self.streak = 1;
        }
        self.streak > self.max_repeats
    }

    pub fn reset(&mut self) {
        self.last_key.clear();
        self.streak = 0;
    }
}

/// Explicit per-turn execution budget preventing runaway loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetStatus {
    Ok,
    NearLimit { remaining_steps: usize },
    Exhausted(&'static str),
}

#[derive(Debug, Clone)]
pub struct TurnBudget {
    steps_used: usize,
    max_steps: usize,
    elapsed_secs: u64,
    max_wall_secs: u64,
}

impl TurnBudget {
    pub fn new(max_steps: usize, max_wall_secs: u64) -> Self {
        Self {
            steps_used: 0,
            max_steps: max_steps.max(1),
            elapsed_secs: 0,
            max_wall_secs: max_wall_secs.max(1),
        }
    }

    pub fn tick_step(&mut self, elapsed_secs: u64) -> BudgetStatus {
        self.steps_used = self.steps_used.saturating_add(1);
        self.elapsed_secs = elapsed_secs;
        self.status()
    }

    pub fn status(&self) -> BudgetStatus {
        if self.elapsed_secs >= self.max_wall_secs {
            return BudgetStatus::Exhausted("wall-clock time budget reached");
        }
        if self.steps_used >= self.max_steps {
            return BudgetStatus::Exhausted("maximum tool step budget reached");
        }
        let remaining = self.max_steps.saturating_sub(self.steps_used);
        if remaining <= 2 {
            return BudgetStatus::NearLimit {
                remaining_steps: remaining,
            };
        }
        BudgetStatus::Ok
    }
}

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

fn fenced_tool_call_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?ms)```[^\n]*\n.*?(?:^|\n)\s*(?:write_file|edit_file|multi_edit|read_file|run_command|delete_file)\s*\(",
        )
        .expect("valid fenced_tool_call regex")
    })
}

fn unverified_edit_claim_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:i\s+(?:have|'ve)\s+(?:saved|updated|edited|modified|written|applied|fixed)|changes?\s+have\s+been\s+(?:saved|applied|written))\b|已保存|已修改|已完成修改",
        )
        .expect("valid unverified_edit_claim regex")
    })
}

/// Detect small models emitting Aria tool calls (e.g. `write_file(...)`) inside fenced code blocks.
pub fn looks_like_fenced_tool_call(text: &str) -> bool {
    !text.is_empty() && fenced_tool_call_regex().is_match(text)
}

/// Detect claims that files were saved/modified when zero real tool calls ran in this turn.
pub fn looks_like_unverified_edit_claim(text: &str) -> bool {
    !text.is_empty() && unverified_edit_claim_regex().is_match(&without_code_spans(text))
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

    #[test]
    fn lite_tool_profile_targets_small_models_only() {
        assert!(should_use_lite_tool_profile("qwen2.5-coder:1.5b"));
        assert!(should_use_lite_tool_profile("aria-code-2b"));
        assert!(should_use_lite_tool_profile("qwen2.5:7b"));
        assert!(should_use_lite_tool_profile("llama3.1-8b"));
        assert!(!should_use_lite_tool_profile("gpt-oss:120b-cloud"));
        assert!(!should_use_lite_tool_profile("deepseek-v3.1:671b-cloud"));
        assert!(!should_use_lite_tool_profile("gemini-3.8-flash"));

        let all = [
            "read_file",
            "run_command",
            "backtest_strategy",
            "canva_edit",
        ];
        assert_eq!(
            filter_tools_for_model("qwen2.5-coder:1.5b", &all),
            vec!["read_file", "run_command"]
        );
        assert_eq!(filter_tools_for_model("gemini-3.8-flash", &all), all);
    }

    #[test]
    fn repeat_call_guard_triggers_after_max_repeats() {
        let mut guard = RepeatCallGuard::new(2);
        assert!(!guard.record("read_file", "{\"path\":\"a.rs\"}"));
        assert!(!guard.record("read_file", "{\"path\":\"a.rs\"}"));
        assert!(guard.record("read_file", "{\"path\":\"a.rs\"}"));
        assert!(!guard.record("read_file", "{\"path\":\"b.rs\"}"));
    }

    #[test]
    fn turn_budget_reports_near_limit_and_exhaustion() {
        let mut budget = TurnBudget::new(4, 30);
        assert_eq!(budget.tick_step(2), BudgetStatus::Ok);
        assert_eq!(
            budget.tick_step(5),
            BudgetStatus::NearLimit { remaining_steps: 2 }
        );
        assert_eq!(
            budget.tick_step(10),
            BudgetStatus::NearLimit { remaining_steps: 1 }
        );
        assert_eq!(
            budget.tick_step(12),
            BudgetStatus::Exhausted("maximum tool step budget reached")
        );

        let mut time_budget = TurnBudget::new(10, 15);
        assert_eq!(
            time_budget.tick_step(15),
            BudgetStatus::Exhausted("wall-clock time budget reached")
        );
    }

    #[test]
    fn detects_fenced_tool_calls_and_unverified_edit_claims() {
        let hallucinated = "```python\nwrite_file(\"paginate.py\", \"def paginate(): pass\")\n```\nI have saved the changes.";
        assert!(looks_like_fenced_tool_call(hallucinated));
        assert!(looks_like_unverified_edit_claim(hallucinated));
        assert!(looks_like_unverified_edit_claim(
            "已修改 paginate.py 并保存。"
        ));
        assert!(!looks_like_fenced_tool_call(
            "```python\nprint('hello')\n```"
        ));
        assert!(!looks_like_unverified_edit_claim(
            "You can edit paginate.py like this."
        ));
    }
}
