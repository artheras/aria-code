//! Full project graph builder for `aria-native index project-graph`.

use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const GRAPH_MIN_NAME: usize = 4;
const GRAPH_MAX_DEFINING: usize = 3;
const GRAPH_MAX_FILES: usize = 20_000;
const GRAPH_MAX_FILE_BYTES: u64 = 1 << 20;

const SKIP_DIRS: [&str; 12] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".next",
    "vendor",
    ".aria",
];

const PACKAGE_MARKERS: [&str; 5] = [
    "pyproject.toml",
    "setup.py",
    "package.json",
    "go.mod",
    "Cargo.toml",
];

const JS_EXTENSIONS: [&str; 8] = [
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSymbol {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub parent: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFile {
    pub language: String,
    pub imports: Vec<String>,
    pub symbols: Vec<ProjectSymbol>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectGraphPayload {
    pub files: BTreeMap<String, ProjectFile>,
    pub defs: BTreeMap<String, Vec<String>>,
    pub refs: BTreeMap<String, Vec<String>>,
    pub mentions: BTreeMap<String, Vec<String>>,
    pub services: BTreeMap<String, String>,
}

pub fn graph_language_of(p: &str) -> &'static str {
    let ext = Path::new(p)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("py") => "python",
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte") => "javascript",
        Some("go") => "go",
        Some("rs") => "rust",
        Some("java") => "java",
        Some("kt" | "kts") => "kotlin",
        Some("scala") => "scala",
        Some("c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh") => "cpp",
        Some("cs") => "csharp",
        Some("swift") => "swift",
        Some("rb") => "ruby",
        Some("php") => "php",
        _ => "",
    }
}

fn graph_is_manifest(p: &str) -> bool {
    let base = Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    PACKAGE_MARKERS.contains(&base)
}

fn walk_dir_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= GRAPH_MAX_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    items.sort();
    for path in items {
        if out.len() >= GRAPH_MAX_FILES {
            return;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if SKIP_DIRS.contains(&name) || name.starts_with('.') {
                continue;
            }
            walk_dir_files(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !graph_language_of(&rel_str).is_empty() || graph_is_manifest(&rel_str) {
                out.push(rel_str);
            }
        }
    }
}

fn graph_files(root: &Path) -> Vec<String> {
    if let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if !stdout.trim().is_empty() {
                let mut files: Vec<String> = stdout
                    .lines()
                    .map(|l| l.trim().replace('\\', "/"))
                    .filter(|l| {
                        !l.is_empty() && (!graph_language_of(l).is_empty() || graph_is_manifest(l))
                    })
                    .take(GRAPH_MAX_FILES)
                    .collect();
                files.truncate(GRAPH_MAX_FILES);
                return files;
            }
        }
    }
    let mut files = Vec::new();
    walk_dir_files(root, root, &mut files);
    files
}

fn symbol_line(text: &str, at: usize) -> usize {
    let clamped = at.min(text.len());
    text[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
}

fn py_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^([ \t]*)(?:async[ \t]+)?(def|class)[ \t]+([A-Za-z_]\w*)").unwrap()
    })
}

fn js_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*(?:export[ \t]+)?(?:default[ \t]+)?(?:async[ \t]+)?(function\*?|class|interface|type|enum|const|let)[ \t]+([A-Za-z_$][\w$]*)").unwrap()
    })
}

fn go_func_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^func[ \t]+(?:\([ \t]*\w*[ \t]*\*?([A-Za-z_]\w*)[^)]*\)[ \t]*)?([A-Za-z_]\w*)",
        )
        .unwrap()
    })
}

fn go_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^type[ \t]+([A-Za-z_]\w*)").unwrap())
}

fn rust_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:async[ \t]+)?(fn|struct|enum|trait|mod|type)[ \t]+([A-Za-z_]\w*)").unwrap()
    })
}

fn ident_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap())
}

fn js_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:\bimport\s[^'"]*?\bfrom\s*|\bimport\s*\(\s*|\brequire\s*\(\s*|\bexport\s[^'"]*?\bfrom\s*|\bimport\s+)['"](\.{1,2}/[^'"]+)['"]"#).unwrap()
    })
}

fn py_from_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*from[ \t]+(\.*[\w.]*)[ \t]+import[ \t]+(\([^)]*\)|[^\n#]+)")
            .unwrap()
    })
}

fn py_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*import[ \t]+([\w.]+(?:[ \t]+as[ \t]+\w+)?(?:[ \t]*,[ \t]*[\w.]+(?:[ \t]+as[ \t]+\w+)?)*)").unwrap()
    })
}

fn go_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?m)^import[ \t]+(?:\w+[ \t]+)?"([^"]+)"|^[ \t]+(?:\w+[ \t]+|_[ \t]+|\.[ \t]+)?"([^"]+)"[ \t]*$"#).unwrap()
    })
}

fn go_mod_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^module[ \t]+(\S+)").unwrap())
}

fn extract_symbols(language: &str, text: &str) -> Vec<ProjectSymbol> {
    let mut out = Vec::new();
    match language {
        "python" => {
            let mut classes: Vec<(usize, String)> = Vec::new();
            for caps in py_def_re().captures_iter(text) {
                let Some(indent_m) = caps.get(1) else {
                    continue;
                };
                let Some(kind_m) = caps.get(2) else { continue };
                let Some(name_m) = caps.get(3) else { continue };
                let indent = indent_m.as_str().replace('\t', "    ").len();
                let kind = kind_m.as_str();
                let name = name_m.as_str();
                while classes.last().is_some_and(|(ci, _)| *ci >= indent) {
                    classes.pop();
                }
                let parent = classes.last().map(|(_, p)| p.clone()).unwrap_or_default();
                out.push(ProjectSymbol {
                    name: name.to_string(),
                    kind: kind.to_string(),
                    parent,
                    line: symbol_line(text, name_m.start()),
                });
                if kind == "class" {
                    classes.push((indent, name.to_string()));
                }
            }
        }
        "javascript" => {
            for caps in js_def_re().captures_iter(text) {
                let Some(kind_m) = caps.get(1) else { continue };
                let Some(name_m) = caps.get(2) else { continue };
                out.push(ProjectSymbol {
                    name: name_m.as_str().to_string(),
                    kind: kind_m.as_str().trim_end_matches('*').to_string(),
                    parent: String::new(),
                    line: symbol_line(text, name_m.start()),
                });
            }
        }
        "go" => {
            for caps in go_func_re().captures_iter(text) {
                let Some(name_m) = caps.get(2) else { continue };
                let parent = caps
                    .get(1)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default();
                out.push(ProjectSymbol {
                    name: name_m.as_str().to_string(),
                    kind: "func".to_string(),
                    parent,
                    line: symbol_line(text, name_m.start()),
                });
            }
            for caps in go_type_re().captures_iter(text) {
                let Some(name_m) = caps.get(1) else { continue };
                out.push(ProjectSymbol {
                    name: name_m.as_str().to_string(),
                    kind: "type".to_string(),
                    parent: String::new(),
                    line: symbol_line(text, name_m.start()),
                });
            }
        }
        "rust" => {
            for caps in rust_def_re().captures_iter(text) {
                let Some(kind_m) = caps.get(1) else { continue };
                let Some(name_m) = caps.get(2) else { continue };
                out.push(ProjectSymbol {
                    name: name_m.as_str().to_string(),
                    kind: kind_m.as_str().to_string(),
                    parent: String::new(),
                    line: symbol_line(text, name_m.start()),
                });
            }
        }
        _ => {}
    }
    out
}

fn clean_posix_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(s) => {
                if let Some(st) = s.to_str() {
                    parts.push(st);
                }
            }
            _ => {}
        }
    }
    parts.join("/")
}

fn posix_dir(p: &str) -> &str {
    match p.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn posix_base(p: &str) -> &str {
    match p.rsplit_once('/') {
        Some((_, base)) => base,
        None => p,
    }
}

fn build_python_modules(files: &BTreeMap<String, ProjectFile>) -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for (p, f) in files {
        if f.language != "python" {
            continue;
        }
        let trimmed = p.strip_suffix(".py").unwrap_or(p);
        let mut parts: Vec<&str> = trimmed.split('/').collect();
        if parts.last().copied() == Some("__init__") {
            parts.pop();
        }
        for start in 0..parts.len() {
            let name = parts[start..].join(".");
            index.entry(name).or_default().push(p.clone());
        }
    }
    index
}

fn pick_module(candidates: Option<&Vec<String>>, importer: &str) -> String {
    let Some(cands) = candidates else {
        return String::new();
    };
    if cands.is_empty() {
        return String::new();
    }
    if cands.len() == 1 {
        return cands[0].clone();
    }
    let shared = |p: &str| -> usize {
        p.split('/')
            .zip(importer.split('/'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    let mut ranked = cands.clone();
    ranked.sort_by(|a, b| shared(b).cmp(&shared(a)));
    if shared(&ranked[0]) > shared(&ranked[1]) {
        ranked[0].clone()
    } else {
        String::new()
    }
}

fn resolve_python_imports(
    p: &str,
    text: &str,
    modules: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut found = Vec::new();
    for caps in py_import_re().captures_iter(text) {
        let Some(list) = caps.get(1) else { continue };
        for item in list.as_str().split(',') {
            if let Some(first) = item.split_whitespace().next() {
                let hit = pick_module(modules.get(first), p);
                if !hit.is_empty() {
                    found.push(hit);
                }
            }
        }
    }
    let dir = posix_dir(p);
    let pkg: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for caps in py_from_re().captures_iter(text) {
        let spec = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let names_raw = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let module = spec.trim_start_matches('.');
        let level = spec.len() - module.len();
        let base = if level > 0 {
            let keep = pkg.len().saturating_sub(level.saturating_sub(1));
            let mut parts: Vec<&str> = pkg[..keep].to_vec();
            if !module.is_empty() {
                parts.push(module);
            }
            parts.join(".")
        } else {
            module.to_string()
        };
        let cleaned = names_raw.replace(['(', ')', '\n', '\\'], " ");
        for item in cleaned.split(',') {
            let Some(first) = item.split_whitespace().next() else {
                continue;
            };
            if first == "*" {
                if !base.is_empty() {
                    let hit = pick_module(modules.get(&base), p);
                    if !hit.is_empty() {
                        found.push(hit);
                    }
                }
                continue;
            }
            let full = if base.is_empty() {
                first.to_string()
            } else {
                format!("{base}.{first}")
            };
            let mut hit = pick_module(modules.get(&full), p);
            if hit.is_empty() && !base.is_empty() {
                hit = pick_module(modules.get(&base), p);
            }
            if !hit.is_empty() {
                found.push(hit);
            }
        }
    }
    found
}

fn resolve_js_imports(p: &str, text: &str, files: &BTreeMap<String, ProjectFile>) -> Vec<String> {
    let mut found = Vec::new();
    let folder = posix_dir(p);
    for caps in js_import_re().captures_iter(text) {
        let Some(spec_m) = caps.get(1) else { continue };
        let joined = if folder.is_empty() {
            spec_m.as_str().to_string()
        } else {
            format!("{folder}/{}", spec_m.as_str())
        };
        let base = clean_posix_path(&joined);
        let mut candidates = vec![base.clone()];
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}{ext}"));
        }
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}/index{ext}"));
        }
        for c in candidates {
            if files.contains_key(&c) {
                found.push(c);
                break;
            }
        }
    }
    found
}

fn go_module_dirs(root: &Path, all_files: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for p in all_files {
        if posix_base(p) != "go.mod" {
            continue;
        }
        let Ok(body) = fs::read_to_string(root.join(p)) else {
            continue;
        };
        if let Some(caps) = go_mod_re().captures(&body) {
            if let Some(m) = caps.get(1) {
                let dir = posix_dir(p).to_string();
                out.insert(m.as_str().to_string(), dir);
            }
        }
    }
    out
}

fn resolve_go_imports(
    text: &str,
    modules: &HashMap<String, String>,
    files: &BTreeMap<String, ProjectFile>,
) -> Vec<String> {
    let block = match text.find("\nfunc ") {
        Some(idx) => &text[..idx],
        None => text,
    };
    let mut found = Vec::new();
    for caps in go_import_re().captures_iter(block) {
        let spec = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        if spec.is_empty() {
            continue;
        }
        for (module, dir) in modules {
            if spec != module && !spec.starts_with(&format!("{module}/")) {
                continue;
            }
            let pkg = spec
                .strip_prefix(module.as_str())
                .unwrap_or("")
                .trim_start_matches('/');
            let pkg_dir = match (dir.is_empty(), pkg.is_empty()) {
                (true, true) => String::new(),
                (true, false) => pkg.to_string(),
                (false, true) => dir.clone(),
                (false, false) => format!("{dir}/{pkg}"),
            };
            for (candidate, f) in files {
                if f.language == "go"
                    && posix_dir(candidate) == pkg_dir
                    && !candidate.ends_with("_test.go")
                {
                    found.push(candidate.clone());
                }
            }
        }
    }
    found
}

fn parse_compose_services(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_services = false;
    let mut services_indent = 0usize;
    let mut current_service: Option<(String, usize)> = None;
    let mut in_build = false;
    let mut build_indent = 0usize;

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if !in_services {
            if trimmed == "services:" {
                in_services = true;
                services_indent = indent;
            }
            continue;
        }
        if indent <= services_indent {
            break;
        }
        if let Some((_, svc_indent)) = &current_service {
            if indent <= *svc_indent {
                current_service = None;
                in_build = false;
            }
        }
        if current_service.is_none() {
            if let Some(name) = trimmed.strip_suffix(':') {
                current_service = Some((name.trim().to_string(), indent));
                in_build = false;
            }
            continue;
        }
        let (svc_name, _) = current_service.as_ref().unwrap();
        if in_build && indent <= build_indent {
            in_build = false;
        }
        if let Some(rest) = trimmed.strip_prefix("build:") {
            let val = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if val.is_empty() {
                in_build = true;
                build_indent = indent;
            } else {
                out.push((svc_name.clone(), val.to_string()));
            }
        } else if in_build {
            if let Some(rest) = trimmed.strip_prefix("context:") {
                let val = rest.trim().trim_matches(|c| c == '"' || c == '\'');
                if !val.is_empty() {
                    out.push((svc_name.clone(), val.to_string()));
                }
            }
        }
    }
    out
}

fn discover_services(root: &Path, all_files: &[String]) -> BTreeMap<String, String> {
    let mut services = BTreeMap::new();
    for name in [
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ] {
        let Ok(body) = fs::read_to_string(root.join(name)) else {
            continue;
        };
        for (svc, ctx) in parse_compose_services(&body) {
            let clean = clean_posix_path(&ctx.replace('\\', "/"));
            services.insert(svc, clean);
        }
    }
    let used: HashSet<String> = services.values().cloned().collect();
    let mut dirs: Vec<String> = all_files
        .iter()
        .filter(|p| graph_is_manifest(p))
        .map(|p| posix_dir(p).to_string())
        .filter(|d| !d.is_empty())
        .collect();
    dirs.sort();
    dirs.dedup();
    for dir in dirs {
        if used.contains(&dir) {
            continue;
        }
        let base = posix_base(&dir).to_string();
        services.entry(base).or_insert(dir);
    }
    services
}

pub fn build_project_graph(root: &Path) -> Result<ProjectGraphPayload, String> {
    let all_files = graph_files(root);
    let parsed: Vec<(String, String, String, Vec<ProjectSymbol>)> = all_files
        .par_iter()
        .filter_map(|p| {
            let language = graph_language_of(p);
            if language.is_empty() {
                return None;
            }
            let full_path = root.join(p);
            let meta = fs::metadata(&full_path).ok()?;
            if !meta.is_file() || meta.len() > GRAPH_MAX_FILE_BYTES {
                return None;
            }
            let bytes = fs::read(&full_path).ok()?;
            let raw = String::from_utf8_lossy(&bytes);
            let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string();
            let symbols = extract_symbols(language, &text);
            Some((p.clone(), language.to_string(), text, symbols))
        })
        .collect();

    let mut files = BTreeMap::new();
    let mut sources = HashMap::new();
    let mut defs: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (p, language, text, symbols) in parsed {
        for s in &symbols {
            let entry = defs.entry(s.name.clone()).or_default();
            if !entry.contains(&p) {
                entry.push(p.clone());
            }
        }
        sources.insert(p.clone(), text);
        files.insert(
            p,
            ProjectFile {
                language,
                imports: Vec::new(),
                symbols,
            },
        );
    }

    let py_modules = build_python_modules(&files);
    let go_modules = go_module_dirs(root, &all_files);

    let resolved_imports: Vec<(String, Vec<String>)> = files
        .par_iter()
        .map(|(p, f)| {
            let text = sources.get(p).map(String::as_str).unwrap_or("");
            let mut imports = match f.language.as_str() {
                "python" => resolve_python_imports(p, text, &py_modules),
                "javascript" => resolve_js_imports(p, text, &files),
                "go" => resolve_go_imports(text, &go_modules, &files),
                _ => Vec::new(),
            };
            imports.sort();
            imports.dedup();
            imports.retain(|item| item != p);
            (p.clone(), imports)
        })
        .collect();

    for (p, imports) in resolved_imports {
        if let Some(f) = files.get_mut(&p) {
            f.imports = imports;
        }
    }

    let wanted: HashSet<&str> = defs
        .iter()
        .filter(|(name, places)| name.len() >= GRAPH_MIN_NAME && places.len() <= GRAPH_MAX_DEFINING)
        .map(|(name, _)| name.as_str())
        .collect();

    let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut mentions: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let mut sorted_sources: Vec<(&String, &String)> = sources.iter().collect();
    sorted_sources.sort_by(|a, b| a.0.cmp(b.0));

    for (p, text) in sorted_sources {
        let mut seen = HashSet::new();
        for m in ident_re().find_iter(text) {
            let token = m.as_str();
            if !defs.contains_key(token) || !seen.insert(token) {
                continue;
            }
            if wanted.contains(token) {
                refs.entry(token.to_string()).or_default().push(p.clone());
            }
            let mention_list = mentions.entry(token.to_string()).or_default();
            if mention_list.len() < 40 {
                mention_list.push(p.clone());
            }
        }
    }

    let services = discover_services(root, &all_files);

    Ok(ProjectGraphPayload {
        files,
        defs,
        refs,
        mentions,
        services,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_project_graph_cross_language() {
        let tmp = std::env::temp_dir().join(format!("aria_graph_proj_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("app")).unwrap();
        fs::create_dir_all(tmp.join("web/src")).unwrap();
        fs::create_dir_all(tmp.join("svc/store")).unwrap();

        fs::write(tmp.join("app/__init__.py"), "").unwrap();
        fs::write(
            tmp.join("app/session.py"),
            "class Session:\n    def refresh(self):\n        pass\n",
        )
        .unwrap();
        fs::write(
            tmp.join("app/api.py"),
            "from .session import Session\ndef handler():\n    return Session()\n",
        )
        .unwrap();
        fs::write(tmp.join("web/package.json"), "{}\n").unwrap();
        fs::write(tmp.join("web/src/view.ts"), "export function render() {}\n").unwrap();
        fs::write(
            tmp.join("web/src/client.ts"),
            "import { render } from './view'\nexport function start() { render() }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("svc/go.mod"),
            "module example.com/svc\n\ngo 1.22\n",
        )
        .unwrap();
        fs::write(
            tmp.join("svc/store/store.go"),
            "package store\ntype Store struct{}\n",
        )
        .unwrap();
        fs::write(
            tmp.join("svc/main.go"),
            "package main\nimport \"example.com/svc/store\"\nfunc main() { _ = store.Store{} }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("docker-compose.yml"),
            "services:\n  api:\n    build: ./app\n  web:\n    build:\n      context: web\n",
        )
        .unwrap();

        let g = build_project_graph(&tmp).expect("build_project_graph should succeed");
        assert!(g.files["app/api.py"]
            .imports
            .contains(&"app/session.py".to_string()));
        assert!(g.files["web/src/client.ts"]
            .imports
            .contains(&"web/src/view.ts".to_string()));
        assert!(g.files["svc/main.go"]
            .imports
            .contains(&"svc/store/store.go".to_string()));
        assert_eq!(g.services.get("api").map(String::as_str), Some("app"));
        assert_eq!(g.services.get("web").map(String::as_str), Some("web"));
        assert_eq!(g.services.get("svc").map(String::as_str), Some("svc"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
