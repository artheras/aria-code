//! `@path`, `@file:...`, and `@img:...` prompt reference extraction.
//!
//! Migrated from `go/runtime/references.go`.
#![allow(dead_code)]

use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub const MAX_REFERENCES_PER_TURN: usize = 16;
pub const MAX_IMAGES_PER_TURN: usize = 4;
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

fn reference_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|\s)@(?:file:)?(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"']+))"#)
            .expect("valid reference regex")
    })
}

fn image_reference_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|\s)@img:(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"']+))"#)
            .expect("valid image reference regex")
    })
}

/// Extract unique `@path` / `@file:"..."` references from a prompt while ignoring emails.
pub fn reference_paths(prompt: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for caps in reference_regex().captures_iter(prompt) {
        let candidate = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if candidate.starts_with("img:") {
            continue;
        }
        if !candidate.is_empty() && !paths.iter().any(|p| p == candidate) {
            paths.push(candidate.to_owned());
        }
    }
    paths
}

/// Extract unique `@img:<path>` references from a prompt.
pub fn reference_image_paths(prompt: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for caps in image_reference_regex().captures_iter(prompt) {
        let candidate = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if !candidate.is_empty() && !paths.iter().any(|p| p == candidate) {
            paths.push(candidate.to_owned());
            if paths.len() >= MAX_IMAGES_PER_TURN {
                break;
            }
        }
    }
    paths
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    pub path: String,
    pub mime_type: &'static str,
    pub data_b64: String,
}

fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// Load validated workspace-scoped `@img:<path>` attachments as base64.
/// Silently skips missing files, path escapes, non-image extensions, and oversized blobs.
pub fn load_image_attachments(workspace: &Path, prompt: &str) -> Vec<ImageAttachment> {
    let Ok(ws_canon) = workspace.canonicalize() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for rel in reference_image_paths(prompt) {
        if rel.contains('\0') {
            continue;
        }
        let rel_path = Path::new(&rel);
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        let Some(mime_type) = image_mime_for_path(rel_path) else {
            continue;
        };
        let Ok(canon) = workspace.join(rel_path).canonicalize() else {
            continue;
        };
        if !canon.starts_with(&ws_canon) || !canon.is_file() {
            continue;
        }
        let Ok(meta) = fs::metadata(&canon) else {
            continue;
        };
        if meta.len() == 0 || meta.len() as usize > MAX_IMAGE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&canon) else {
            continue;
        };
        out.push(ImageAttachment {
            path: rel,
            mime_type,
            data_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
    }
    out
}

/// Attach loaded `@img:` references to the last user message using Ollama's `"images"` field.
pub fn attach_images_ollama(messages: &mut [Value], images: &[ImageAttachment]) {
    if images.is_empty() {
        return;
    }
    let Some(last) = messages
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return;
    };
    if let Some(obj) = last.as_object_mut() {
        obj.insert(
            "images".into(),
            Value::Array(images.iter().map(|i| json!(i.data_b64)).collect()),
        );
    }
}

/// Attach loaded `@img:` references to the last user message using OpenAI `image_url` parts.
pub fn attach_images_openai(messages: &mut [Value], images: &[ImageAttachment]) {
    if images.is_empty() {
        return;
    }
    let Some(last) = messages
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return;
    };
    let text = last
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut parts = vec![json!({ "type": "text", "text": text })];
    for img in images {
        parts.push(json!({
            "type": "image_url",
            "image_url": {
                "url": format!("data:{};base64,{}", img.mime_type, img.data_b64)
            }
        }));
    }
    if let Some(obj) = last.as_object_mut() {
        obj.insert("content".into(), Value::Array(parts));
    }
}

/// Attach loaded `@img:` references to the last user message using Anthropic Messages `image` blocks.
pub fn attach_images_anthropic(messages: &mut [Value], images: &[ImageAttachment]) {
    if images.is_empty() {
        return;
    }
    let Some(last) = messages
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return;
    };
    let text = last
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut blocks = Vec::with_capacity(images.len() + 1);
    for img in images {
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": img.mime_type,
                "data": img.data_b64,
            }
        }));
    }
    blocks.push(json!({ "type": "text", "text": text }));
    if let Some(obj) = last.as_object_mut() {
        obj.insert("content".into(), Value::Array(blocks));
    }
}

/// Attach loaded `@img:` references to the last user content using Gemini `inlineData` parts.
pub fn attach_images_gemini(contents: &mut [Value], images: &[ImageAttachment]) {
    if images.is_empty() {
        return;
    }
    let Some(last) = contents
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return;
    };
    if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
        for img in images {
            parts.push(json!({
                "inlineData": {
                    "mimeType": img.mime_type,
                    "data": img.data_b64,
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_quoted_and_unquoted_references_without_emails() {
        let prompt = r#"Check @src/main.rs @file:"docs/design notes.md", @'a b.txt', and email user@example.com plus @src/main.rs"#;
        assert_eq!(
            reference_paths(prompt),
            vec!["src/main.rs", "docs/design notes.md", "a b.txt"]
        );
    }

    #[test]
    fn extracts_and_loads_workspace_scoped_image_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        fs::create_dir_all(ws.join("shots")).unwrap();
        let png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        fs::write(ws.join("shots/ui bug.png"), png).unwrap();
        fs::write(ws.join("notes.txt"), "not an image").unwrap();

        let prompt = r#"Inspect @img:"shots/ui bug.png" @img:../escape.png @img:notes.txt"#;
        assert_eq!(
            reference_paths(prompt),
            Vec::<String>::new(),
            "@img: should not pollute text file references"
        );
        let imgs = load_image_attachments(ws, prompt);
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].mime_type, "image/png");
        assert_eq!(imgs[0].path, "shots/ui bug.png");

        let mut ollama_msgs = vec![json!({"role": "user", "content": prompt})];
        attach_images_ollama(&mut ollama_msgs, &imgs);
        assert_eq!(ollama_msgs[0]["images"].as_array().unwrap().len(), 1);

        let mut openai_msgs = vec![json!({"role": "user", "content": prompt})];
        attach_images_openai(&mut openai_msgs, &imgs);
        let parts = openai_msgs[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));

        let mut anthropic_msgs = vec![json!({"role": "user", "content": prompt})];
        attach_images_anthropic(&mut anthropic_msgs, &imgs);
        let blocks = anthropic_msgs[0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["source"]["media_type"], "image/png");
        assert_eq!(blocks[1]["type"], "text");

        let mut gemini_contents = vec![json!({"role": "user", "parts": [{"text": prompt}]})];
        attach_images_gemini(&mut gemini_contents, &imgs);
        let gparts = gemini_contents[0]["parts"].as_array().unwrap();
        assert_eq!(gparts[1]["inlineData"]["mimeType"], "image/png");
    }
}
