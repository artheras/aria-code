//! CLI parser and handler for `aria providers [list|add|remove]`.

use crate::{engine, state};
use serde_json::{json, Value};
use std::{env, path::Path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvidersCmd {
    List { json: bool },
    Add(engine::cloud::CustomProviderConfig),
    Remove(String),
}

const USAGE: &str = "Usage:\n  aria providers [list] [--json]\n  aria providers add <id> --base-url URL [--protocol openai|anthropic|gemini|ollama] [--name NAME] [--api-key-env ENV] [--default-model MODEL]\n  aria providers remove <id>";

pub fn parse_args(args: &[String]) -> Result<ProvidersCmd, String> {
    match args.first().map(String::as_str) {
        None => Ok(ProvidersCmd::List { json: false }),
        Some("--json") if args.len() == 1 => Ok(ProvidersCmd::List { json: true }),
        Some("list") => {
            let mut json = false;
            for arg in &args[1..] {
                if arg == "--json" {
                    json = true;
                } else {
                    return Err(USAGE.to_owned());
                }
            }
            Ok(ProvidersCmd::List { json })
        }
        Some("add") => {
            let Some(id) = args.get(1).filter(|s| !s.starts_with('-')) else {
                return Err(USAGE.to_owned());
            };
            let mut base_url: Option<String> = None;
            let mut protocol = "openai".to_owned();
            let mut name: Option<String> = None;
            let mut api_key_env: Option<String> = None;
            let mut default_model: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--base-url" => {
                        let val = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
                        base_url = Some(val.clone());
                        i += 2;
                    }
                    "--protocol" => {
                        let val = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
                        protocol = engine::cloud::validate_custom_provider_protocol(val)?;
                        i += 2;
                    }
                    "--name" => {
                        let val = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
                        name = Some(val.clone());
                        i += 2;
                    }
                    "--api-key-env" => {
                        let val = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
                        api_key_env = Some(engine::cloud::validate_env_var_name(val)?);
                        i += 2;
                    }
                    "--default-model" => {
                        let val = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
                        default_model = Some(val.clone());
                        i += 2;
                    }
                    "--api-key" => {
                        return Err(
                            "Refusing to store a literal API key in config.json; use --api-key-env ENV_NAME instead"
                                .to_owned(),
                        );
                    }
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let Some(base_url) = base_url else {
                return Err(format!("Missing required --base-url.\n{USAGE}"));
            };
            Ok(ProvidersCmd::Add(engine::cloud::CustomProviderConfig {
                id: id.trim().to_ascii_lowercase(),
                name: name.unwrap_or_else(|| id.trim().to_owned()),
                base_url,
                protocol,
                api_key_env,
                default_model,
            }))
        }
        Some("remove" | "rm") => {
            if args.len() != 2 || args[1].trim().is_empty() {
                return Err(USAGE.to_owned());
            }
            Ok(ProvidersCmd::Remove(args[1].trim().to_owned()))
        }
        _ => Err(USAGE.to_owned()),
    }
}

pub fn run(cmd: ProvidersCmd, workspace: &Path) -> Result<i32, String> {
    match cmd {
        ProvidersCmd::List { json: _ } => {
            let rows: Vec<Value> = engine::provider_presets::PROVIDER_PRESETS
                .iter()
                .map(|p| {
                    let key_set = p.env_key.is_empty()
                        || env::var(p.env_key)
                            .map(|v| !v.trim().is_empty())
                            .unwrap_or(false);
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "base_url": p.base_url,
                        "model": p.model,
                        "env_key": p.env_key,
                        "key_set": key_set,
                        "key_url": p.key_url,
                        "source": "preset",
                    })
                })
                .collect();
            let custom: Vec<Value> = engine::cloud::load_custom_providers(workspace)
                .into_values()
                .map(|c| {
                    let key_set = c.api_key_is_set().unwrap_or(true);
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "base_url": c.base_url,
                        "protocol": c.protocol,
                        "api_key_env": c.api_key_env,
                        "default_model": c.default_model,
                        "key_set": key_set,
                        "source": "custom",
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "providers": rows,
                    "custom_providers": custom,
                }))
                .unwrap_or_default()
            );
            Ok(0)
        }
        ProvidersCmd::Add(cfg) => {
            let path = state::root()?.join("config.json");
            engine::cloud::save_custom_provider_to_file(&path, &cfg)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "action": "add",
                    "id": cfg.id.trim().to_ascii_lowercase(),
                    "protocol": cfg.protocol,
                    "base_url": cfg.base_url,
                    "api_key_env": cfg.api_key_env,
                    "default_model": cfg.default_model,
                    "config": path.display().to_string(),
                }))
                .unwrap_or_default()
            );
            Ok(0)
        }
        ProvidersCmd::Remove(id) => {
            let path = state::root()?.join("config.json");
            let removed = engine::cloud::remove_custom_provider_from_file(&path, &id)?;
            if !removed {
                return Err(format!(
                    "Custom provider `{id}` not found in {}",
                    path.display()
                ));
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "action": "remove",
                    "id": id.trim().to_ascii_lowercase(),
                    "config": path.display().to_string(),
                }))
                .unwrap_or_default()
            );
            Ok(0)
        }
    }
}
