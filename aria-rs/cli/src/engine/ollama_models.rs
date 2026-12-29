#![allow(dead_code)]

//! Ollama installed-model verification helper.
//!
//! Ported from `go/runtime/ollama_models.go`. Rechecks installed models on
//! selection and inference; never substitutes a different tag, family, or
//! cloud provider (only matches exact name or `<name>:latest` when untagged).

/// Resolves `requested` against `installed_names`, allowing an implicit `:latest`
/// suffix only when `requested` does not already specify a tag.
pub fn require_ollama_model(installed_names: &[String], requested: &str) -> Result<String, String> {
    for name in installed_names {
        if name == requested {
            return Ok(name.clone());
        }
    }
    let tail = match requested.rfind('/') {
        Some(idx) => &requested[idx + 1..],
        None => requested,
    };
    if !requested.is_empty() && !tail.contains(':') {
        let with_latest = format!("{requested}:latest");
        for name in installed_names {
            if name == &with_latest {
                return Ok(name.clone());
            }
        }
    }
    let shown: Vec<&str> = installed_names
        .iter()
        .take(10)
        .map(String::as_str)
        .collect();
    let installed = if shown.is_empty() {
        "(none)".to_string()
    } else {
        shown.join(", ")
    };
    Err(format!(
        "Ollama model {requested:?} is not installed. Installed models: {installed}. Run ollama pull <model>, then select it with /model ollama <model>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_and_latest_only_when_untagged() {
        let installed = vec!["qwen2.5:latest".to_string(), "llama3.2:3b".to_string()];
        assert_eq!(
            require_ollama_model(&installed, "qwen2.5").expect("implicit latest"),
            "qwen2.5:latest"
        );
        assert_eq!(
            require_ollama_model(&installed, "llama3.2:3b").expect("exact"),
            "llama3.2:3b"
        );
        assert!(require_ollama_model(&installed, "llama3.2:8b").is_err());
        assert!(require_ollama_model(&[], "llama3.2")
            .expect_err("empty installed")
            .contains("(none)"));
    }
}
