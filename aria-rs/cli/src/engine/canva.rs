#![allow(dead_code)]

//! Canva Connect OAuth2 PKCE & token state helpers.
//!
//! Ported from `go/runtime/canva.go`. Keeps Canva app credentials strictly in
//! `CANVA_CLIENT_ID` / `CANVA_CLIENT_SECRET` environment variables and persists
//! tokens in `<state>/canva_tokens.json` with restrictive permissions.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const CANVA_AUTH_URL: &str = "https://www.canva.com/api/oauth/authorize";
pub const CANVA_API_BASE: &str = "https://api.canva.com/rest/v1";
pub const CANVA_REDIRECT_PORT: u16 = 53219;
pub const CANVA_SCOPES: &str = "asset:read asset:write brandtemplate:meta:read brandtemplate:content:read design:content:read design:content:write";

#[derive(Debug, Clone, PartialEq)]
pub struct CanvaTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: f64,
}

impl CanvaTokens {
    pub fn is_fresh(&self, now_unix: f64) -> bool {
        !self.access_token.is_empty() && (self.expires_at - now_unix) > 60.0
    }

    pub fn to_json(&self) -> Value {
        json!({
            "access_token": self.access_token,
            "refresh_token": self.refresh_token,
            "expires_at": self.expires_at,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let access_token = v.get("access_token")?.as_str()?.to_string();
        if access_token.is_empty() {
            return None;
        }
        let refresh_token = v
            .get("refresh_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let expires_at = v.get("expires_at").and_then(Value::as_f64).unwrap_or(0.0);
        Some(Self {
            access_token,
            refresh_token,
            expires_at,
        })
    }
}

pub fn canva_app_credentials() -> Result<(String, String), String> {
    let id = env::var("CANVA_CLIENT_ID")
        .unwrap_or_default()
        .trim()
        .to_string();
    let secret = env::var("CANVA_CLIENT_SECRET")
        .unwrap_or_default()
        .trim()
        .to_string();
    if id.is_empty() || secret.is_empty() {
        return Err(
            "set CANVA_CLIENT_ID and CANVA_CLIENT_SECRET (your Canva Connect app at canva.com/developers) in the environment Aria runs in"
                .to_string(),
        );
    }
    Ok((id, secret))
}

pub fn canva_token_path(state_root: &Path) -> PathBuf {
    state_root.join("canva_tokens.json")
}

pub fn save_canva_tokens(state_root: &Path, tokens: &CanvaTokens) -> Result<(), String> {
    let path = canva_token_path(state_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string_pretty(&tokens.to_json()).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_canva_tokens(state_root: &Path) -> Result<CanvaTokens, String> {
    let path = canva_token_path(state_root);
    let raw = fs::read_to_string(&path)
        .map_err(|_| "Canva is not connected: run `aria-runtime canva connect` once".to_string())?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|_| "Canva is not connected: run `aria-runtime canva connect` once".to_string())?;
    CanvaTokens::from_json(&val)
        .ok_or_else(|| "Canva is not connected: run `aria-runtime canva connect` once".to_string())
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn saves_and_loads_canva_tokens_and_checks_freshness() {
        let dir = tempdir().expect("tempdir");
        let tokens = CanvaTokens {
            access_token: "acc-123".to_string(),
            refresh_token: "ref-456".to_string(),
            expires_at: 2000.0,
        };
        save_canva_tokens(dir.path(), &tokens).expect("save");
        let loaded = load_canva_tokens(dir.path()).expect("load");
        assert_eq!(loaded, tokens);
        assert!(loaded.is_fresh(1900.0));
        assert!(!loaded.is_fresh(1950.0));
    }

    #[test]
    fn pkce_challenge_is_url_safe_without_padding() {
        let challenge = pkce_s256_challenge("verifier-example");
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        assert!(!challenge.contains('/'));
    }
}
