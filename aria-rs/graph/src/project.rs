//! Full project graph builder for `aria-native index project-graph`.

use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const GRAPH_MIN_NAME: usize = 4;
const GRAPH_MAX_DEFINING: usize = 3;
const GRAPH_DEPTH: usize = 3;
const GRAPH_HUB_FAN_OUT: usize = 20;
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
    #[serde(default)]
    pub summary: String,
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
    ranked.sort_by_key(|a| std::cmp::Reverse(shared(a)));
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
    let summary = summarize_parts(&files, &defs, &services);

    Ok(ProjectGraphPayload {
        files,
        defs,
        refs,
        mentions,
        services,
        summary,
    })
}

pub fn summarize_project_graph(g: &ProjectGraphPayload) -> String {
    summarize_parts(&g.files, &g.defs, &g.services)
}

fn summarize_parts(
    files: &BTreeMap<String, ProjectFile>,
    defs: &BTreeMap<String, Vec<String>>,
    services: &BTreeMap<String, String>,
) -> String {
    let mut edges = 0usize;
    let mut tests = 0usize;
    for (p, f) in files {
        edges += f.imports.len();
        if is_test_path(p) {
            tests += 1;
        }
    }
    let mut text = format!(
        "Project graph: {} files · {} symbols · {} imports · {} test files",
        files.len(),
        defs.len(),
        edges,
        tests
    );
    if !services.is_empty() {
        let mut names: Vec<String> = services
            .iter()
            .map(|(name, dir)| {
                let d = if dir.is_empty() { "." } else { dir.as_str() };
                format!("{name} ({d})")
            })
            .collect();
        names.sort();
        text.push_str("\nServices: ");
        text.push_str(&names.join(", "));
    }
    text.push_str("\n\n/impact <path|symbol> … shows what a change reaches");
    text
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectImpactPayload {
    pub targets: Vec<String>,
    pub unresolved: Vec<String>,
    pub direct: Vec<String>,
    pub indirect: Vec<String>,
    pub tests: Vec<String>,
    pub services: Vec<String>,
    #[serde(default)]
    pub breadth: String,
    #[serde(default)]
    pub rendered: String,
    #[serde(default)]
    pub report_line: String,
}

pub fn impact_report_line(r: &ProjectImpactPayload) -> String {
    if r.targets.is_empty() || r.unresolved == r.targets {
        return String::new();
    }
    let reach = r.direct.len() + r.indirect.len();
    let file_word = if reach == 1 { "file" } else { "files" };
    let test_word = if r.tests.len() == 1 { "test" } else { "tests" };
    let breadth = if r.breadth.is_empty() {
        impact_breadth(r.direct.len(), r.indirect.len())
    } else {
        r.breadth.as_str()
    };
    let mut parts = vec![
        breadth.to_string(),
        format!("{reach} {file_word} depend on it"),
        format!("{} {test_word}", r.tests.len()),
    ];
    if !r.services.is_empty() {
        parts.push(r.services.join(", "));
    }
    parts.join(" · ")
}

pub fn impact_breadth(direct_len: usize, indirect_len: usize) -> &'static str {
    let reach = direct_len + indirect_len;
    if reach == 0 {
        "isolated"
    } else if reach <= 5 {
        "narrow"
    } else if reach <= 25 {
        "moderate"
    } else {
        "wide"
    }
}

pub fn render_project_impact(r: &ProjectImpactPayload, limit: usize) -> String {
    let targets = if r.targets.is_empty() {
        "(nothing)".to_string()
    } else {
        r.targets.join(", ")
    };
    let breadth = if r.breadth.is_empty() {
        impact_breadth(r.direct.len(), r.indirect.len())
    } else {
        r.breadth.as_str()
    };
    let mut lines = vec![format!("Impact of {targets}: {breadth}")];
    if !r.unresolved.is_empty() {
        lines.push(format!("  not found: {}", r.unresolved.join(", ")));
    }
    let mut block = |title: &str, items: &[String]| {
        if items.is_empty() {
            return;
        }
        lines.push(format!("  {title} ({})", items.len()));
        for (i, item) in items.iter().enumerate() {
            if i == limit {
                lines.push(format!("    … and {} more", items.len() - limit));
                break;
            }
            lines.push(format!("    {item}"));
        }
    };
    block("Used directly by", &r.direct);
    block("Reached through imports", &r.indirect);
    block("Tests", &r.tests);
    if !r.services.is_empty() {
        lines.push(format!("  Services  {}", r.services.join(", ")));
    }
    if r.direct.len() + r.indirect.len() + r.tests.len() == 0 {
        lines.push("  Nothing else in the repository depends on it.".to_string());
    }
    lines.join("\n")
}

fn test_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(^|/)(tests?|__tests__|spec)/|(^|/)test_[^/]+$|_test\.[a-z]+$|\.(test|spec)\.[a-z]+$",
        )
        .unwrap()
    })
}

fn is_test_path(p: &str) -> bool {
    test_path_re().is_match(&p.replace('\\', "/"))
}

fn resolve_target(root: &Path, files: &BTreeMap<String, ProjectFile>, target: &str) -> String {
    let mut raw = target.trim().to_string();
    let target_path = Path::new(&raw);
    if target_path.is_absolute() {
        let Ok(rel) = target_path.strip_prefix(root) else {
            return String::new();
        };
        raw = rel.to_string_lossy().to_string();
    }
    raw = raw.replace('\\', "/");
    let raw = raw.strip_prefix("./").unwrap_or(&raw);
    if files.contains_key(raw) {
        return raw.to_string();
    }
    let suffix = format!("/{raw}");
    let matches: Vec<&String> = files.keys().filter(|p| p.ends_with(&suffix)).collect();
    if matches.len() == 1 {
        return matches[0].clone();
    }
    String::new()
}

fn service_of(services: &BTreeMap<String, String>, p: &str) -> String {
    let mut best = String::new();
    let mut best_len: isize = -1;
    for (name, dir) in services {
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        if (dir.is_empty() || p == dir || p.starts_with(&prefix)) && (dir.len() as isize) > best_len
        {
            best = name.clone();
            best_len = dir.len() as isize;
        }
    }
    best
}

pub fn compute_project_impact(
    root: &Path,
    targets: &[String],
) -> Result<ProjectImpactPayload, String> {
    let g = build_project_graph(root)?;
    compute_project_impact_for_graph(root, &g, targets)
}

pub fn compute_project_impact_for_graph(
    root: &Path,
    g: &ProjectGraphPayload,
    targets: &[String],
) -> Result<ProjectImpactPayload, String> {
    let mut importers: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, f) in &g.files {
        for target in &f.imports {
            importers
                .entry(target.as_str())
                .or_default()
                .push(p.as_str());
        }
    }

    let mut origin: HashSet<String> = HashSet::new();
    let mut changed: HashSet<String> = HashSet::new();
    let mut direct: HashSet<String> = HashSet::new();
    let mut unresolved: Vec<String> = Vec::new();

    for target in targets {
        let resolved = resolve_target(root, &g.files, target);
        if !resolved.is_empty() {
            origin.insert(resolved.clone());
            changed.insert(resolved.clone());
            if let Some(imps) = importers.get(resolved.as_str()) {
                for &u in imps {
                    direct.insert(u.to_string());
                }
            }
            if let Some(f) = g.files.get(&resolved) {
                for s in &f.symbols {
                    if !s.parent.is_empty() {
                        continue;
                    }
                    if g.defs.get(&s.name).is_some_and(|d| d.contains(&resolved)) {
                        if let Some(users) = g.refs.get(&s.name) {
                            for u in users {
                                direct.insert(u.clone());
                            }
                        }
                    }
                }
            }
            direct.remove(&resolved);
            continue;
        }

        let parts: Vec<&str> = target.split('.').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            unresolved.push(target.clone());
            continue;
        }
        let last = parts[parts.len() - 1];
        let mut defining: HashSet<String> = g
            .defs
            .get(last)
            .map(|v| v.iter().cloned().collect())
            .unwrap_or_default();
        let mut users: HashSet<String> = g
            .refs
            .get(last)
            .map(|v| v.iter().cloned().collect())
            .unwrap_or_default();
        for &outer in &parts[..parts.len() - 1] {
            let outer_refs: HashSet<&String> = g
                .refs
                .get(outer)
                .map(|v| v.iter().collect())
                .unwrap_or_default();
            users.retain(|u| outer_refs.contains(u));
            if let Some(outer_defs) = g.defs.get(outer) {
                let outer_def_set: HashSet<&String> = outer_defs.iter().collect();
                if !outer_def_set.is_empty() {
                    defining.retain(|d| outer_def_set.contains(d));
                }
            }
        }
        if defining.is_empty() && users.is_empty() {
            unresolved.push(target.clone());
            continue;
        }
        origin.extend(defining);
        direct.extend(users);
    }

    for o in &origin {
        direct.remove(o);
    }

    let mut frontier: VecDeque<(String, usize)> = VecDeque::new();
    let mut visited: HashSet<String> = HashSet::new();
    for p in &direct {
        frontier.push_back((p.clone(), 1));
        visited.insert(p.clone());
    }
    for p in &changed {
        frontier.push_back((p.clone(), 1));
    }
    for p in &origin {
        visited.insert(p.clone());
    }

    let mut indirect: HashSet<String> = HashSet::new();
    while let Some((p, depth)) = frontier.pop_front() {
        let is_hub = posix_base(&p) == "__init__.py"
            || g.files
                .get(&p)
                .is_some_and(|f| f.imports.len() > GRAPH_HUB_FAN_OUT);
        if depth > GRAPH_DEPTH || (!changed.contains(&p) && is_hub) {
            continue;
        }
        if let Some(parents) = importers.get(p.as_str()) {
            for &parent in parents {
                if visited.insert(parent.to_string()) {
                    indirect.insert(parent.to_string());
                    frontier.push_back((parent.to_string(), depth + 1));
                }
            }
        }
    }

    for p in &direct {
        indirect.remove(p);
    }

    let mut tests_set: BTreeSet<String> = BTreeSet::new();
    let mut services_set: BTreeSet<String> = BTreeSet::new();
    for set in [&origin, &direct, &indirect] {
        for p in set {
            if is_test_path(p) && !origin.contains(p) {
                tests_set.insert(p.clone());
            }
            let svc = service_of(&g.services, p);
            if !svc.is_empty() {
                services_set.insert(svc);
            }
        }
    }

    let mut direct_vec: Vec<String> = direct.into_iter().collect();
    direct_vec.sort();
    let mut indirect_vec: Vec<String> = indirect.into_iter().collect();
    indirect_vec.sort();

    let mut payload = ProjectImpactPayload {
        targets: targets.to_vec(),
        unresolved,
        direct: direct_vec,
        indirect: indirect_vec,
        tests: tests_set.into_iter().collect(),
        services: services_set.into_iter().collect(),
        breadth: String::new(),
        rendered: String::new(),
        report_line: String::new(),
    };
    payload.breadth = impact_breadth(payload.direct.len(), payload.indirect.len()).to_string();
    payload.rendered = render_project_impact(&payload, 12);
    payload.report_line = impact_report_line(&payload);
    Ok(payload)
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
        assert!(g.summary.contains("Project graph:"));
        assert!(g
            .summary
            .contains("Services: api (app), svc (svc), web (web)"));

        let impact = compute_project_impact_for_graph(&tmp, &g, &["app/session.py".to_string()])
            .expect("compute_project_impact_for_graph should succeed");
        assert_eq!(impact.breadth, "narrow");
        assert_eq!(
            impact.report_line,
            "narrow · 1 file depend on it · 0 tests · api"
        );
        assert!(impact.rendered.contains("Impact of app/session.py: narrow"));
        assert!(impact.rendered.contains("app/api.py"));
        assert_eq!(render_project_impact(&impact, 1), impact.rendered);

        let _ = fs::remove_dir_all(&tmp);
    }
}
