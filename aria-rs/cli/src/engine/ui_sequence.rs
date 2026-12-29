//! Ordering rule for browser and desktop MCP actions.
//!
//! A UI action must be chosen after the model has had its own turn to read the
//! previous observation. A fresh-looking ID in the same batch is not evidence
//! the model has seen the result. The browser/desktop adapter still validates
//! the live target and its own approval; this is not a replacement for either.

use std::collections::{HashMap, HashSet};

const ONE_CALL_PER_RESPONSE: &str = "The UI call was not run: use one UI tool per model response, and read its result before choosing the next action.";
const OBSERVE_FIRST: &str = "The UI call was not run: first observe the current screen, then choose a visible target from that result in a separate response.";

#[derive(Debug, Default)]
pub struct UiSequence {
    observed: HashMap<String, bool>,
    seen: HashSet<String>,
}

/// Split mcp__<server>__<action> when the action is a browser or desktop UI tool.
fn ui_tool(name: &str) -> Option<(&str, &str)> {
    let qualified = name.strip_prefix("mcp__")?;
    let (server, action) = qualified.split_once("__")?;
    if server.is_empty() {
        return None;
    }
    matches!(
        action,
        "browser_open"
            | "browser_observe"
            | "browser_click"
            | "browser_fill"
            | "browser_select"
            | "browser_press"
            | "browser_drag"
            | "browser_batch"
            | "browser_scroll"
            | "browser_hover"
            | "browser_history"
            | "browser_tabs"
            | "browser_close"
            | "computer_observe"
            | "computer_find"
            | "computer_action"
            | "computer_close"
    )
    .then_some((server, action))
}

fn is_observation(action: &str) -> bool {
    matches!(
        action,
        "browser_observe" | "computer_observe" | "computer_find"
    )
}

fn targets_visible_control(action: &str) -> bool {
    matches!(
        action,
        "browser_click"
            | "browser_fill"
            | "browser_select"
            | "browser_press"
            | "browser_drag"
            | "browser_batch"
            | "browser_hover"
            | "computer_action"
    )
}

fn scope_key(server: &str, action: &str) -> String {
    if action.starts_with("computer_") {
        format!("{server}:computer")
    } else {
        format!("{server}:browser")
    }
}

impl UiSequence {
    /// Start a new model response.
    pub fn next_round(&mut self) {
        self.seen.clear();
    }

    /// Why this call must not run now, or None when it may (including every non-UI tool).
    pub fn check(&mut self, name: &str) -> Option<&'static str> {
        let (server, action) = ui_tool(name)?;
        let key = scope_key(server, action);
        if !self.seen.insert(server.to_string()) {
            return Some(ONE_CALL_PER_RESPONSE);
        }
        if targets_visible_control(action) && !self.observed.get(&key).copied().unwrap_or(false) {
            return Some(OBSERVE_FIRST);
        }
        // An unsuccessful action or a navigation may still have changed the UI.
        // Consume the observation before attempting any non-observation action.
        if !is_observation(action) {
            self.observed.remove(&key);
        }
        None
    }

    /// Record a finished call; only observations unlock the next action.
    pub fn completed(&mut self, name: &str, success: bool) {
        let Some((server, action)) = ui_tool(name) else {
            return;
        };
        if is_observation(action) {
            self.observed.insert(scope_key(server, action), success);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_separate_observation_and_reobserves_after_failure() {
        const OBSERVE: &str = "mcp__desktop__browser_observe";
        const CLICK: &str = "mcp__desktop__browser_click";
        const FILL: &str = "mcp__desktop__browser_fill";
        let mut u = UiSequence::default();
        u.next_round();
        assert!(
            u.check(CLICK).is_some(),
            "click without observation was accepted"
        );
        u.next_round();
        assert!(u.check(OBSERVE).is_none(), "observe should be allowed");
        u.completed(OBSERVE, true);
        assert!(
            u.check(CLICK).is_some(),
            "action planned in the same response as the read was accepted"
        );
        u.next_round();
        assert!(
            u.check(CLICK).is_none(),
            "first action after observation was blocked"
        );
        u.completed(CLICK, false);
        u.next_round();
        assert!(
            u.check(FILL).is_some(),
            "fill after an unsuccessful action used a stale observation"
        );
        u.next_round();
        assert!(
            u.check(OBSERVE).is_none(),
            "re-observation should be allowed"
        );
        u.completed(OBSERVE, false);
        u.next_round();
        assert!(
            u.check(FILL).is_some(),
            "failed observation unlocked action"
        );
    }

    #[test]
    fn keeps_adapters_separate_and_leaves_ordinary_mcp_alone() {
        let mut u = UiSequence::default();
        u.next_round();
        for name in [
            "mcp__finance__financial_backtest",
            "mcp__second__browser_open",
            "mcp__first__computer_observe",
        ] {
            assert!(u.check(name).is_none(), "{name}");
            u.completed(name, true);
        }
        u.next_round();
        assert!(
            u.check("mcp__second__browser_click").is_some()
                && u.check("mcp__first__browser_click").is_some(),
            "observation leaked across adapters"
        );
        u.next_round();
        assert!(
            u.check("mcp__first__computer_action").is_none(),
            "computer observation should unlock computer action"
        );
    }

    #[test]
    fn local_tools_are_never_sequenced() {
        let mut u = UiSequence::default();
        u.next_round();
        for _ in 0..3 {
            assert!(u.check("run_command").is_none());
            assert!(u.check("browser_click").is_none());
        }
    }
}
