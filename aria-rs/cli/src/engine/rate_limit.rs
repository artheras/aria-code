//! Headless and cloud HTTP 429 rate-limit handling with bounded retry wait.
//!
//! Prevents unattended `aria exec` / `aria stream` runs from hanging for hours
//! on large `Retry-After` headers (for example 18-hour quota windows) while
//! still retrying short transient 429 bursts cleanly.

use std::cell::RefCell;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default maximum seconds to wait on HTTP 429 `Retry-After` in headless runs.
pub const DEFAULT_MAX_RETRY_WAIT_SECS: u64 = 300;

/// Distinct non-zero exit code (EX_TEMPFAIL) when a run aborts due to 429 wait cap.
pub const RATE_LIMIT_EXIT_CODE: i32 = 75;

/// Maximum number of retry attempts when `Retry-After` is within the wait cap.
const MAX_RETRY_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitAbort {
    pub provider: String,
    pub model: String,
    pub status_code: u16,
    pub retry_after_secs: u64,
    pub max_retry_wait_secs: u64,
    pub raw_header: Option<String>,
    pub detail: String,
}

impl RateLimitAbort {
    fn is_quota_exhausted(&self) -> bool {
        let low = self.detail.to_ascii_lowercase();
        low.contains("insufficient_quota")
            || low.contains("credit_balance_exhausted")
            || low.contains("no credits remaining")
            || low.contains("billing")
    }

    /// Human-readable guidance without silently switching models.
    pub fn format_message(&self, checkpoint_path: Option<&str>) -> String {
        let quota_exhausted = self.is_quota_exhausted();
        let header = if quota_exhausted {
            format!(
                "Quota exhausted (HTTP {}) from {} ({}): no API credits remaining — add credits or switch provider/model.",
                self.status_code, self.provider, self.model
            )
        } else if self.retry_after_secs > self.max_retry_wait_secs {
            format!(
                "Rate limit (HTTP {}) from {} ({}): Retry-After is {}s, which exceeds --max-retry-wait={}s.",
                self.status_code,
                self.provider,
                self.model,
                self.retry_after_secs,
                self.max_retry_wait_secs
            )
        } else {
            format!(
                "Rate limit (HTTP {}) from {} ({}): retries exhausted (last Retry-After {}s, --max-retry-wait={}s).",
                self.status_code,
                self.provider,
                self.model,
                self.retry_after_secs,
                self.max_retry_wait_secs
            )
        };
        let mut lines = vec![header];
        if let Some(cp) = checkpoint_path {
            lines.push(format!("Saved resumable checkpoint to: {cp}"));
            lines.push("Resume later with: aria handoff load".to_owned());
        }
        lines.push("Explicit fallback options (Aria never switches models silently):".to_owned());
        lines.push(
            r#"  - Local Ollama: aria exec --local --model <ollama-model> "<prompt>""#.to_owned(),
        );
        lines.push(
            r#"  - Another cloud model: aria exec --model <provider/model> "<prompt>""#.to_owned(),
        );
        if !quota_exhausted {
            lines.push(format!(
                r#"  - Allow a longer wait: aria exec --max-retry-wait {} "<prompt>""#,
                self.retry_after_secs.max(self.max_retry_wait_secs + 60)
            ));
        }
        lines.join("\n")
    }
}

thread_local! {
    static MAX_RETRY_WAIT_SCOPE: RefCell<Option<u64>> = const { RefCell::new(None) };
    static LAST_RATE_LIMIT_ABORT: RefCell<Option<RateLimitAbort>> = const { RefCell::new(None) };
}

struct MaxRetryWaitReset(Option<u64>);

impl Drop for MaxRetryWaitReset {
    fn drop(&mut self) {
        MAX_RETRY_WAIT_SCOPE.with(|c| *c.borrow_mut() = self.0);
    }
}

/// Run `f` with an active `--max-retry-wait` cap (and clear any prior abort state).
pub fn with_max_retry_wait_scope<R>(limit_secs: Option<u64>, f: impl FnOnce() -> R) -> R {
    LAST_RATE_LIMIT_ABORT.with(|c| *c.borrow_mut() = None);
    let prev = MAX_RETRY_WAIT_SCOPE.with(|c| {
        c.borrow_mut()
            .replace(limit_secs.unwrap_or(DEFAULT_MAX_RETRY_WAIT_SECS))
    });
    let _reset = MaxRetryWaitReset(prev);
    f()
}

/// Take the structured `RateLimitAbort` recorded during the most recent call, if any.
pub fn take_last_abort() -> Option<RateLimitAbort> {
    LAST_RATE_LIMIT_ABORT.with(|c| c.borrow_mut().take())
}

fn record_abort(abort: RateLimitAbort) {
    LAST_RATE_LIMIT_ABORT.with(|c| *c.borrow_mut() = Some(abort));
}

/// Parse `--max-retry-wait` / `ARIA_MAX_RETRY_WAIT` integer seconds.
pub fn parse_max_retry_wait(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let secs = trimmed.parse::<u64>().map_err(|_| {
        format!("--max-retry-wait must be a non-negative integer (seconds), got '{trimmed}'")
    })?;
    Ok(secs)
}

/// Resolve effective max retry wait seconds and its source (`cli`, `env`, or `default`).
pub fn resolve_max_retry_wait(cli_override: Option<u64>) -> Result<(u64, &'static str), String> {
    if let Some(secs) = cli_override {
        return Ok((secs, "cli"));
    }
    if let Ok(raw) = std::env::var("ARIA_MAX_RETRY_WAIT") {
        if !raw.trim().is_empty() {
            return Ok((parse_max_retry_wait(&raw)?, "env:ARIA_MAX_RETRY_WAIT"));
        }
    }
    Ok((DEFAULT_MAX_RETRY_WAIT_SECS, "default"))
}

/// Effective max retry wait seconds for the current thread (scope -> env -> default).
pub fn current_max_retry_wait_secs() -> u64 {
    if let Some(scoped) = MAX_RETRY_WAIT_SCOPE.with(|c| *c.borrow()) {
        return scoped;
    }
    if let Ok(raw) = std::env::var("ARIA_MAX_RETRY_WAIT") {
        if let Ok(secs) = parse_max_retry_wait(&raw) {
            return secs;
        }
    }
    DEFAULT_MAX_RETRY_WAIT_SECS
}

/// Parse an HTTP `Retry-After` header (delta-seconds or IMF-fixdate) or JSON body hint,
/// falling back to bounded exponential backoff (`2, 4, 8` seconds).
pub fn parse_retry_after_secs(header: Option<&str>, body: &str, attempt: u32) -> u64 {
    if let Some(raw) = header.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(secs) = raw.parse::<u64>() {
            return secs;
        }
        if let Ok(f) = raw.parse::<f64>() {
            if f.is_finite() && f >= 0.0 {
                return f.ceil() as u64;
            }
        }
        if let Some(secs) = parse_http_date_delta_secs(raw, SystemTime::now()) {
            return secs;
        }
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
        for ptr in [
            "/retry_after",
            "/retryAfter",
            "/error/retry_after",
            "/error/retryAfter",
        ] {
            if let Some(n) = val.pointer(ptr).and_then(|v| v.as_u64()) {
                return n;
            }
            if let Some(f) = val.pointer(ptr).and_then(|v| v.as_f64()) {
                if f.is_finite() && f >= 0.0 {
                    return f.ceil() as u64;
                }
            }
        }
    }
    // Bounded exponential backoff when no Retry-After hint is provided.
    2u64.saturating_pow(attempt.min(4) + 1)
}

/// Minimal IMF-fixdate (`Mon, 28 Dec 2026 12:00:00 GMT`) parser returning seconds from `now`.
fn parse_http_date_delta_secs(raw: &str, now: SystemTime) -> Option<u64> {
    let (_, rest) = raw.split_once(',')?;
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() != 5 || !parts[4].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month: u32 = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i32 = parts[2].parse().ok()?;
    let time_parts: Vec<&str> = parts[3].split(':').collect();
    if time_parts.len() != 3 {
        return None;
    }
    let hour: u32 = time_parts[0].parse().ok()?;
    let min: u32 = time_parts[1].parse().ok()?;
    let sec: u32 = time_parts[2].parse().ok()?;
    if day == 0 || day > 31 || hour > 23 || min > 59 || sec > 59 || year < 1970 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let target_secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add((hour as u64) * 3600 + (min as u64) * 60 + (sec as u64))?;
    let now_secs = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(target_secs.saturating_sub(now_secs))
}

/// Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < 0 {
        None
    } else {
        Some(days)
    }
}

fn sleep_interruptible(wait: Duration, should_cancel: &impl Fn() -> bool) -> Result<(), String> {
    let deadline = std::time::Instant::now() + wait;
    while std::time::Instant::now() < deadline {
        aria_core::execution::ensure_running(should_cancel())?;
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    aria_core::execution::ensure_running(should_cancel())?;
    Ok(())
}

/// POST a JSON payload to a cloud provider endpoint with HTTP 429 `Retry-After` guard.
///
/// When HTTP 429 is returned:
/// - If `Retry-After` (or backoff) exceeds `current_max_retry_wait_secs()`, aborts immediately,
///   stores a structured `RateLimitAbort`, and returns `Err`.
/// - Otherwise sleeps interruptibly and retries up to `MAX_RETRY_ATTEMPTS`.
pub fn post_json_with_rate_limit_guard(
    provider_name: &str,
    model: &str,
    endpoint_url: &str,
    headers: &[(&str, &str)],
    payload: &str,
    timeout: Duration,
    should_cancel: &impl Fn() -> bool,
) -> Result<String, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let max_wait = current_max_retry_wait_secs();

    for attempt in 0..=MAX_RETRY_ATTEMPTS {
        aria_core::execution::ensure_running(should_cancel())?;
        let mut req = agent.post(endpoint_url).content_type("application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut resp = req.send(payload).map_err(|e| {
            if should_cancel() {
                "Cancelled".to_owned()
            } else {
                format!("{provider_name} agent request failed: {e}")
            }
        })?;
        aria_core::execution::ensure_running(should_cancel())?;

        let status = resp.status().as_u16();
        let retry_after_header = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = resp.body_mut().read_to_string().map_err(|e| {
            if should_cancel() {
                "Cancelled".to_owned()
            } else {
                format!("Read response failed: {e}")
            }
        })?;
        aria_core::execution::ensure_running(should_cancel())?;

        if (200..300).contains(&status) {
            return Ok(body);
        }

        if status == 429 {
            let wait_secs = parse_retry_after_secs(retry_after_header.as_deref(), &body, attempt);
            let snippet: String = body.trim().chars().take(240).collect();
            if wait_secs > max_wait || attempt == MAX_RETRY_ATTEMPTS {
                let abort = RateLimitAbort {
                    provider: provider_name.to_owned(),
                    model: model.to_owned(),
                    status_code: status,
                    retry_after_secs: wait_secs,
                    max_retry_wait_secs: max_wait,
                    raw_header: retry_after_header,
                    detail: if snippet.is_empty() {
                        "HTTP 429 Too Many Requests".to_owned()
                    } else {
                        snippet
                    },
                };
                let msg = abort.format_message(None);
                record_abort(abort);
                return Err(msg);
            }
            sleep_interruptible(Duration::from_secs(wait_secs), should_cancel)?;
            continue;
        }

        let snippet: String = body.trim().chars().take(300).collect();
        return Err(if snippet.is_empty() {
            format!("{provider_name} agent request failed: http status: {status}")
        } else {
            format!("{provider_name} agent request failed (HTTP {status}): {snippet}")
        });
    }

    Err(format!(
        "{provider_name} agent request failed: rate limit retries exhausted"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Read a full HTTP request, including the POST body. Closing the socket
    /// with unread bytes makes Windows abort the client with WSAECONNABORTED
    /// (os error 10053) even after a complete response was written.
    fn read_http_request(stream: &mut TcpStream) -> std::io::Result<()> {
        stream.set_nodelay(true)?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(&mut *stream);
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("content-length:") {
                content_length = rest.trim().parse().unwrap_or(0);
            }
        }
        if content_length > 0 {
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body)?;
        }
        Ok(())
    }

    fn write_http_response(stream: &mut TcpStream, resp: &str) -> std::io::Result<()> {
        stream.write_all(resp.as_bytes())?;
        stream.flush()?;
        // Half-close so the client sees EOF after Content-Length bytes, then
        // wait until it closes. Dropping immediately after write RSTs Windows.
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 256];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        Ok(())
    }

    #[test]
    fn parses_retry_after_delta_seconds_json_and_http_date() {
        assert_eq!(parse_retry_after_secs(Some("65943"), "", 0), 65943);
        assert_eq!(parse_retry_after_secs(Some("12.4"), "", 0), 13);
        assert_eq!(
            parse_retry_after_secs(None, r#"{"error":{"retry_after":45}}"#, 0),
            45
        );
        assert_eq!(parse_retry_after_secs(None, "", 0), 2);
        assert_eq!(parse_retry_after_secs(None, "", 1), 4);

        let base = UNIX_EPOCH + Duration::from_secs(1_798_459_200); // 2026-12-28 12:00:00 GMT
        let delta = parse_http_date_delta_secs("Mon, 28 Dec 2026 12:10:00 GMT", base);
        assert_eq!(delta, Some(600));
    }

    #[test]
    fn aborts_immediately_when_retry_after_exceeds_max_retry_wait() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream).unwrap();
            let body = r#"{"error":{"message":"rate limit exceeded"}}"#;
            let resp = format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 65943\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            write_http_response(&mut stream, &resp).unwrap();
        });

        let url = format!("http://{addr}/v1/chat/completions");
        let started = std::time::Instant::now();
        let res = with_max_retry_wait_scope(Some(30), || {
            post_json_with_rate_limit_guard(
                "OpenAI",
                "gpt-4o",
                &url,
                &[],
                "{}",
                Duration::from_secs(5),
                &|| false,
            )
        });
        let elapsed = started.elapsed();
        server.join().unwrap();

        let err = res.expect_err("oversized Retry-After must abort");
        assert!(
            err.contains("Retry-After is 65943s"),
            "abort must come from the 429 wait cap, not a transport error: {err}"
        );
        // Immediate abort: well under --max-retry-wait=30s and the 65943s header.
        // The bound leaves room for slow CI hosts without accepting a wait.
        assert!(
            elapsed < Duration::from_secs(10),
            "rate-limit abort took {elapsed:?}; expected an immediate abort"
        );
        let abort = take_last_abort().expect("structured rate limit abort recorded");
        assert_eq!(abort.status_code, 429);
        assert_eq!(abort.retry_after_secs, 65943);
        assert_eq!(abort.max_retry_wait_secs, 30);
        assert_eq!(abort.raw_header.as_deref(), Some("65943"));
        let msg = abort.format_message(Some(".aria/handoffs/latest.json"));
        assert!(msg.contains("65943s"));
        assert!(msg.contains("30s"));
        assert!(msg.contains(".aria/handoffs/latest.json"));
        assert!(msg.contains("--local --model"));
    }

    #[test]
    fn retries_and_succeeds_when_retry_after_is_within_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                read_http_request(&mut stream).unwrap();
                let n = hits_bg.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let body = r#"{"error":"slow down"}"#;
                    let resp = format!(
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    write_http_response(&mut stream, &resp).unwrap();
                } else {
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    write_http_response(&mut stream, &resp).unwrap();
                }
            }
        });

        let url = format!("http://{addr}/v1/chat/completions");
        let res = with_max_retry_wait_scope(Some(10), || {
            post_json_with_rate_limit_guard(
                "OpenAI",
                "gpt-4o",
                &url,
                &[],
                "{}",
                Duration::from_secs(5),
                &|| false,
            )
        });
        server.join().unwrap();

        assert_eq!(res.unwrap(), r#"{"ok":true}"#);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(take_last_abort().is_none());
    }

    #[test]
    fn format_message_distinguishes_quota_exhausted_cap_exceeded_and_retries_exhausted() {
        let base = RateLimitAbort {
            provider: "OpenAI".into(),
            model: "gpt-4.1-mini".into(),
            status_code: 429,
            retry_after_secs: 16,
            max_retry_wait_secs: 300,
            raw_header: None,
            detail: String::new(),
        };
        let retries_msg = base.format_message(None);
        assert!(retries_msg.contains("retries exhausted"));
        assert!(!retries_msg.contains("which exceeds"));

        let quota = RateLimitAbort {
            detail: "insufficient_quota: credit_balance_exhausted".into(),
            ..base.clone()
        };
        let quota_msg = quota.format_message(None);
        assert!(quota_msg.contains("Quota exhausted"));
        assert!(!quota_msg.contains("--max-retry-wait"));

        let cap = RateLimitAbort {
            retry_after_secs: 600,
            ..base
        };
        let cap_msg = cap.format_message(None);
        assert!(cap_msg.contains("which exceeds --max-retry-wait=300s"));
    }
}
