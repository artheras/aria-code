//! Pure text-formatting helpers for the chat TUI (zero frame/layout side effects).

use super::app::App;
use super::{hang, theme::Palette};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Calm single-line summary shown above the latest assistant reply after a
/// turn finishes, matching Codex / Claude Code's collapsible thinking trace.
pub(super) fn thinking_summary_line(secs: u64, zh: bool, p: Palette) -> Line<'static> {
    let text = if zh {
        format!("∘ 思考用时 {secs}s · Ctrl+O")
    } else {
        format!("∘ Thought for {secs}s · Ctrl+O")
    };
    Line::styled(text, Style::new().fg(p.muted))
}

/// Fold verbose multi-line error output to a calm 3-line summary unless the
/// user expanded details with Ctrl+O. Returns `(lines, has_folded_hint)`.
pub(super) fn format_error_summary(text: &str, expanded: bool, zh: bool) -> (Vec<String>, bool) {
    let all: Vec<&str> = text.lines().collect();
    if expanded || all.len() <= 3 {
        return (all.into_iter().map(str::to_owned).collect(), false);
    }
    let non_empty: Vec<&str> = all
        .iter()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect();
    if non_empty.len() <= 3 {
        return (non_empty.into_iter().map(str::to_owned).collect(), false);
    }
    let first = non_empty[0];
    let cause = non_empty
        .iter()
        .skip(1)
        .find(|line| {
            let trimmed = line.trim();
            !trimmed.starts_with("Traceback")
                && (trimmed.contains("Error")
                    || trimmed.contains("error:")
                    || trimmed.contains("Exception")
                    || trimmed.contains("Caused by")
                    || trimmed.contains("failed")
                    || trimmed.contains("timeout")
                    || trimmed.contains("HTTP ")
                    || trimmed.contains("Permission"))
        })
        .copied()
        .unwrap_or(non_empty[1]);
    let hidden = non_empty.len().saturating_sub(2);
    let hint = if zh {
        format!("… 已折叠 {hidden} 行 · Ctrl+O 查看完整日志")
    } else {
        format!("… +{hidden} more lines · Ctrl+O for full log")
    };
    (vec![first.to_owned(), cause.to_owned(), hint], true)
}

/// Render a sent user message as a sleek full-width soft-tinted band
/// (Claude Code style), keeping multi-line wrapping hanging under `› `.
pub(super) fn user_band(text: &str, width: u16, p: Palette) -> Vec<Line<'static>> {
    let raw: Vec<Line<'static>> = text
        .lines()
        .map(|s| Line::styled(s.to_owned(), Style::new()))
        .collect();
    let wrapped = hang::hang(
        raw,
        vec![
            Span::styled("›", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)),
            Span::raw(" "),
        ],
        width,
    );
    let target_w = usize::from(width);
    wrapped
        .into_iter()
        .map(|line| {
            let used: usize = line
                .spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let mut spans: Vec<Span<'static>> = line
                .spans
                .into_iter()
                .map(|s| Span::styled(s.content, s.style.bg(p.user_bg)))
                .collect();
            if target_w > used {
                spans.push(Span::styled(
                    " ".repeat(target_w - used),
                    Style::new().bg(p.user_bg),
                ));
            }
            Line::from(spans).style(Style::new().bg(p.user_bg))
        })
        .collect()
}

pub(super) fn operation_target<'a>(target: &'a str, workspace: &str) -> std::borrow::Cow<'a, str> {
    let path = std::path::Path::new(target);
    if path.is_absolute() && !workspace.is_empty() {
        if let Ok(relative) = path.strip_prefix(workspace) {
            if relative.as_os_str().is_empty() {
                return ".".into();
            }
            return relative.to_string_lossy().into_owned().into();
        }
    }
    target.into()
}

/// `/Users/me/project` as `~/project`, the way a shell prompt shows it.
pub(super) fn home_short(path: &str) -> String {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    home_short_in(path, &home)
}

pub(super) fn home_short_in(path: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    if home.len() > 1 {
        if path == home {
            return "~".into();
        }
        if let Some(rest) = path.strip_prefix(home) {
            if rest.starts_with(['/', '\\']) {
                return format!("~{rest}");
            }
        }
    }
    path.to_owned()
}

pub(super) fn workspace_tail(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut used = 1;
    for grapheme in text.graphemes(true).rev() {
        if used + grapheme.width() > width {
            break;
        }
        used += grapheme.width();
        kept.push(grapheme);
    }
    format!("…{}", kept.into_iter().rev().collect::<String>())
}

/// "gemini-3.8-flash" as "Gemini 3.8 Flash", "gpt-oss-120b" as "GPT OSS 120B".
/// Only plain lower-case ids are reworded; anything else (Ollama tags such as
/// `qwen2.5:7b`, mixed case) is shown as given. `/model` lists the exact ids.
pub(super) fn display_model(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or(id);
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
    {
        return id.to_owned();
    }
    // Version numbers split by dashes ("sonnet-5-5") read as "5.5".
    let mut words: Vec<String> = Vec::new();
    for word in id.split('-').filter(|w| !w.is_empty()) {
        let numeric = word.chars().all(|c| c.is_ascii_digit());
        match words.last_mut() {
            Some(last) if numeric && last.chars().all(|c| c.is_ascii_digit() || c == '.') => {
                last.push('.');
                last.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
    }
    words
        .iter()
        .map(|word| match word.as_str() {
            "gpt" | "glm" | "oss" | "ai" | "vl" => word.to_ascii_uppercase(),
            w if w.ends_with('b') && w[..w.len() - 1].parse::<f64>().is_ok() => {
                format!("{}B", &w[..w.len() - 1])
            }
            w => {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn tool_label<'a>(tool: &'a str, app: &App) -> &'a str {
    let name = tool.rsplit("__").next().unwrap_or(tool);
    match name {
        "list_files" | "glob" => app.tr("List files", "查看目录"),
        "read_file" => app.tr("Read file", "读取文件"),
        "search_code" | "find_symbol" | "grep" => app.tr("Search code", "搜索代码"),
        "run_command" => app.tr("Run command", "执行命令"),
        "write_file" => app.tr("Write file", "写入文件"),
        "edit_file" | "multi_edit" | "apply_patch" => app.tr("Edit file", "修改文件"),
        "repo_map" => app.tr("Map project", "查看项目结构"),
        "web_search" => app.tr("Search web", "网页搜索"),
        "fetch_url" => app.tr("Fetch URL", "读取网页"),
        "get_market_data" | "get_crypto_data" | "get_forex_data" | "financial_quote" => {
            app.tr("Quote", "行情")
        }
        "backtest_strategy"
        | "cloud_backtest"
        | "run_portfolio_backtest"
        | "financial_backtest" => app.tr("Backtest", "回测"),
        _ => tool,
    }
}

/// `text` cut to at most `max` display columns, with an ellipsis when it was cut.
pub(super) fn fit(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        let w = g.width();
        if used + w + 1 > max {
            break;
        }
        out.push_str(g);
        used += w;
    }
    out.push('…');
    out
}

pub(super) fn permission_phrase(app: &App) -> String {
    let mode = match app.permission.as_str() {
        "workspace-write" => app.tr("writes need approval", "写入需确认"),
        "read-only" | "plan" => app.tr("read only", "只读"),
        "accept-edits" => app.tr("edits allowed", "可直接改文件"),
        "" => "",
        other => other,
    };
    let network = if app.network {
        app.tr("network on", "网络开")
    } else {
        app.tr("network off", "网络关")
    };
    if mode.is_empty() {
        network.to_owned()
    } else {
        format!("{mode} · {network}")
    }
}
