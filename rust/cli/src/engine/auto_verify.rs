#![allow(dead_code)]

//! Failure diagnostic extraction for automated verification loops.
//!
//! Ported from `go/runtime/auto_verify.go`. Distills verbose test/compiler logs
//! down to the key failing lines (up to 40 lines / 3000 chars) for rapid
//! self-repair.

const MAX_DIAG_LINES: usize = 40;
const FALLBACK_TAIL_LINES: usize = 25;
const MAX_DIAG_CHARS: usize = 3000;

/// Distills verbose test/compiler logs down to key failing lines and up to
/// 2 trailing context lines per marker.
pub fn extract_failure_diagnostics(output: &str) -> String {
    let normalized = output.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut key_lines: Vec<&str> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        let is_marker = trimmed.contains("--- FAIL:")
            || trimmed.starts_with("FAIL\t")
            || trimmed.starts_with("FAILED ")
            || trimmed.starts_with("E   ")
            || upper.contains("ERROR:")
            || upper.contains("PANIC:")
            || trimmed.contains("AssertionError")
            || trimmed.contains("error[E")
            || trimmed.contains(": undefined:");

        if is_marker {
            key_lines.push(line);
            for next in lines.iter().skip(i + 1).take(2) {
                if !next.trim().is_empty() {
                    key_lines.push(next);
                }
            }
        }
    }

    if key_lines.is_empty() {
        let start = lines.len().saturating_sub(FALLBACK_TAIL_LINES);
        key_lines.extend_from_slice(&lines[start..]);
    }
    if key_lines.len() > MAX_DIAG_LINES {
        key_lines.truncate(MAX_DIAG_LINES);
    }

    let out = key_lines.join("\n");
    if out.chars().count() > MAX_DIAG_CHARS {
        let prefix: String = out.chars().take(MAX_DIAG_CHARS).collect();
        format!("{prefix}\n... [truncated]")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_failure_diagnostics_keeps_markers_and_drops_noise() {
        let sample = [
            "=== RUN   TestExample",
            "some noisy setup line 1",
            "some noisy setup line 2",
            "--- FAIL: TestExample (0.01s)",
            "    example_test.go:42: expected 10, got 5",
            "FAIL\tgithub.com/artheras/aria-code/go/runtime\t0.123s",
        ]
        .join("\n");

        let diag = extract_failure_diagnostics(&sample);
        assert!(diag.contains("--- FAIL: TestExample"));
        assert!(diag.contains("example_test.go:42: expected 10, got 5"));
        assert!(!diag.contains("some noisy setup line 1"));
    }

    #[test]
    fn extract_failure_diagnostics_falls_back_to_tail_and_caps_length() {
        let noisy: Vec<String> = (0..30).map(|i| format!("plain line {i}")).collect();
        let diag = extract_failure_diagnostics(&noisy.join("\n"));
        assert!(!diag.contains("plain line 0"));
        assert!(diag.contains("plain line 29"));

        let huge = format!("ERROR: {}", "x".repeat(4000));
        let capped = extract_failure_diagnostics(&huge);
        assert!(capped.ends_with("\n... [truncated]"));
    }
}
