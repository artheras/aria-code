//! OS system proxy discovery (macOS `scutil --proxy`) and environment fallback.
//!
//! Migrated from `go/runtime/system_proxy.go`.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::process::Command;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

/// Parse macOS `scutil --proxy` output into a `ProxyConfig`.
pub fn parse_system_proxy(text: &str) -> ProxyConfig {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut exceptions: Vec<String> = Vec::new();
    let mut inside_exceptions = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("ExceptionsList :") {
            inside_exceptions = true;
            continue;
        }
        if line == "}" {
            inside_exceptions = false;
            continue;
        }
        let Some((key, value)) = line.split_once(" : ") else {
            continue;
        };
        if inside_exceptions {
            if key.trim().parse::<usize>().is_ok() {
                exceptions.push(value.trim().to_owned());
            }
            continue;
        }
        values.insert(key.trim().to_owned(), value.trim().to_owned());
    }

    let endpoint = |prefix: &str| -> Option<String> {
        let enabled = values.get(&format!("{prefix}Enable"))?.as_str() == "1";
        let host = values.get(&format!("{prefix}Proxy"))?.trim();
        if !enabled || host.is_empty() {
            return None;
        }
        let port: u16 = values.get(&format!("{prefix}Port"))?.trim().parse().ok()?;
        if port == 0 {
            return None;
        }
        if host.contains(':') {
            Some(format!("http://[{host}]:{port}"))
        } else {
            Some(format!("http://{host}:{port}"))
        }
    };

    ProxyConfig {
        http_proxy: endpoint("HTTP"),
        https_proxy: endpoint("HTTPS"),
        no_proxy: if exceptions.is_empty() {
            None
        } else {
            Some(exceptions.join(","))
        },
    }
}

/// Read system proxy settings (currently macOS `scutil --proxy`, empty on other OSes).
pub fn read_system_proxy() -> ProxyConfig {
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = Command::new("scutil").arg("--proxy").output() {
            if output.status.success() {
                return parse_system_proxy(&String::from_utf8_lossy(&output.stdout));
            }
        }
    }
    let _ = Command::new("true");
    ProxyConfig::default()
}

/// Resolve proxy settings from env (`HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`) first, then OS proxy.
pub fn resolve_proxy_config() -> ProxyConfig {
    let env_http = std::env::var("HTTP_PROXY")
        .or_else(|_| std::env::var("http_proxy"))
        .ok()
        .filter(|s| !s.trim().is_empty());
    let env_https = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .ok()
        .filter(|s| !s.trim().is_empty());
    let env_no = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .ok()
        .filter(|s| !s.trim().is_empty());

    if env_http.is_some() || env_https.is_some() {
        return ProxyConfig {
            http_proxy: env_http,
            https_proxy: env_https,
            no_proxy: env_no,
        };
    }
    let mut sys = read_system_proxy();
    if env_no.is_some() {
        sys.no_proxy = env_no;
    }
    sys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scutil_proxy_output_and_exceptions() {
        let sample = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
}
"#;
        let parsed = parse_system_proxy(sample);
        assert_eq!(parsed.http_proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parsed.https_proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parsed.no_proxy.as_deref(), Some("*.local,169.254/16"));
    }
}
