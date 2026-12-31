//! Secret redaction helpers for logs, HTML traces, and Proof-of-Work exports.
//!
//! Pure regex scrubbing with zero external network calls or mutations.

use regex::Regex;
use std::sync::OnceLock;

fn secret_patterns() -> &'static [(Regex, &'static str)] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATTERNS
        .get_or_init(|| {
            vec![
                (
                    Regex::new(r"\bsk-ant-[A-Za-z0-9\-_]{16,}").unwrap(),
                    "[REDACTED_ANTHROPIC_KEY]",
                ),
                (
                    Regex::new(r"\bsk-(?:proj-)?[A-Za-z0-9\-_]{20,}").unwrap(),
                    "[REDACTED_API_KEY]",
                ),
                (
                    Regex::new(r"\bxai-[A-Za-z0-9\-_]{20,}").unwrap(),
                    "[REDACTED_XAI_KEY]",
                ),
                (
                    Regex::new(r"\b(?:ghp|gho|ghu|ghs)_[A-Za-z0-9]{20,}").unwrap(),
                    "[REDACTED_GITHUB_TOKEN]",
                ),
                (
                    Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{20,}").unwrap(),
                    "[REDACTED_GITHUB_TOKEN]",
                ),
                (
                    Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
                    "[REDACTED_AWS_KEY_ID]",
                ),
                (
                    Regex::new(r"\bAIza[0-9A-Za-z\-_]{35}\b").unwrap(),
                    "[REDACTED_GOOGLE_API_KEY]",
                ),
                (
                    Regex::new(r"(?i)\b(Bearer\s+)[A-Za-z0-9\-._~+/]{16,}=*").unwrap(),
                    "${1}[REDACTED_TOKEN]",
                ),
                (
                    Regex::new(
                        r"(?i)\b([A-Z0-9_]*(?:API_KEY|SECRET_KEY|ACCESS_TOKEN|AUTH_TOKEN|AWS_SECRET_ACCESS_KEY))\s*[:=]\s*['\x22]?([A-Za-z0-9\-._~+/]{12,})['\x22]?",
                    )
                    .unwrap(),
                    "$1=[REDACTED]",
                ),
            ]
        })
        .as_slice()
}

/// Scrub high-confidence API keys, cloud credentials, and bearer tokens from text.
pub fn redact_secrets(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = input.to_owned();
    for (re, replacement) in secret_patterns() {
        if re.is_match(&out) {
            out = re.replace_all(&out, *replacement).into_owned();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_api_keys_and_tokens_without_touching_sha256() {
        let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let sample = format!(
            "OPENAI_API_KEY=sk-proj-1234567890abcdefghij12345 \
             ant=sk-ant-api03-abcdefghijklmnop \
             gh=ghp_1234567890abcdefghij1234 \
             aws=AKIAIOSFODNN7EXAMPLE \
             xai=xai-1234567890abcdefghij \
             hdr=\"Authorization: Bearer supersecrettoken123456\" \
             sha={sha}"
        );
        let redacted = redact_secrets(&sample);
        assert!(!redacted.contains("sk-proj-1234567890"));
        assert!(!redacted.contains("sk-ant-api03-"));
        assert!(!redacted.contains("ghp_1234567890"));
        assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!redacted.contains("xai-1234567890"));
        assert!(!redacted.contains("supersecrettoken123456"));
        assert!(redacted.contains("[REDACTED_ANTHROPIC_KEY]"));
        assert!(redacted.contains("[REDACTED_GITHUB_TOKEN]"));
        assert!(redacted.contains("[REDACTED_AWS_KEY_ID]"));
        assert!(redacted.contains("[REDACTED_XAI_KEY]"));
        assert!(redacted.contains("Bearer [REDACTED_TOKEN]"));
        assert!(redacted.contains(sha));
    }
}
