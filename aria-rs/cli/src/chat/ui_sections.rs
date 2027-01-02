//! Pure header, welcome, delivery, and inspection-summary line builders for the chat TUI.

use super::app::App;
use super::format::{display_model, fit, home_short, permission_phrase, workspace_tail};
use super::labels::display_provider;
use super::theme::Palette;
use super::ui::INSPECTIONS;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

pub(super) fn inspection_groups(
    app: &App,
) -> (
    std::collections::HashMap<usize, (usize, usize)>,
    std::collections::HashSet<usize>,
) {
    let mut starts = std::collections::HashMap::new();
    let mut folded = std::collections::HashSet::new();
    if app.details {
        return (starts, folded);
    }
    let foldable = |i: usize| {
        app.entries[i].action.as_ref().is_some_and(|a| {
            a.done
                && a.success
                && !a.cancelled
                && a.approval.is_empty()
                && a.error.is_empty()
                && INSPECTIONS.contains(&a.tool.as_str())
        })
    };
    let mut i = 0;
    while i < app.entries.len() {
        if !foldable(i) {
            i += 1;
            continue;
        }
        let start = i;
        while i < app.entries.len() && foldable(i) {
            i += 1;
        }
        if i - start >= 2 {
            let reads = (start..i)
                .filter(|&k| app.entries[k].action.as_ref().unwrap().tool == "read_file")
                .count();
            starts.insert(start, (reads, i - start - reads));
            folded.extend(start + 1..i);
        }
    }
    (starts, folded)
}

pub(super) fn inspection_summary(app: &App, reads: usize, others: usize) -> String {
    let files = |n: usize| {
        if app.zh() {
            format!("读取了 {n} 个文件")
        } else if n == 1 {
            "Read 1 file".to_owned()
        } else {
            format!("Read {n} files")
        }
    };
    let looked = |n: usize| {
        if app.zh() {
            format!("查看了 {n} 处")
        } else if n == 1 {
            "looked in 1 place".to_owned()
        } else {
            format!("looked in {n} places")
        }
    };
    match (reads, others) {
        (r, 0) => files(r),
        (0, o) => {
            let mut text = looked(o);
            if let Some(first) = text.get(..1) {
                text = first.to_uppercase() + &text[1..];
            }
            text
        }
        (r, o) => format!("{}{}{}", files(r), app.tr(", ", "，"), looked(o)),
    }
}

/// An approval's context, with any unified diff in it drawn the way an editor
/// shows one: line numbers, added lines on green, removed lines on red.
/// The delivery report, coloured as the Python REPL prints it: the status by
/// outcome, headings dim, ✓ green, ✗ red, × and ⚠ highlighted.
fn summarize_delivery_badge(text: &str) -> Option<(String, bool)> {
    let mut section = "";
    let mut files_changed = 0usize;
    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut verify_label: Option<&str> = None;
    let mut has_fail = false;
    let mut has_pass = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "DONE" {
            continue;
        }
        if matches!(
            trimmed,
            "Changed"
                | "Verified"
                | "Behaviour"
                | "Review"
                | "Risk"
                | "Contract"
                | "Checkpoint"
                | "Next"
        ) {
            section = trimmed;
            continue;
        }
        if section == "Changed" {
            files_changed += 1;
            for tok in trimmed.split_whitespace() {
                if let Some(num) = tok.strip_prefix('+').and_then(|s| s.parse::<usize>().ok()) {
                    lines_added = lines_added.saturating_add(num);
                } else if let Some(num) =
                    tok.strip_prefix('-').and_then(|s| s.parse::<usize>().ok())
                {
                    lines_removed = lines_removed.saturating_add(num);
                }
            }
        } else if section == "Verified" {
            if trimmed.starts_with('✗') {
                has_fail = true;
                if verify_label.is_none() {
                    verify_label = Some(trimmed.trim_start_matches('✗').trim());
                }
            } else if trimmed.starts_with('✓') {
                has_pass = true;
                if verify_label.is_none() {
                    verify_label = Some(trimmed.trim_start_matches('✓').trim());
                }
            }
        }
    }
    if files_changed == 0 && !has_fail && !has_pass {
        return None;
    }
    let state = if has_fail {
        super::format::CompletionState::Failed
    } else if has_pass {
        super::format::CompletionState::Verified
    } else {
        super::format::CompletionState::Unverified
    };
    let badge = super::format::format_completion_badge(&super::format::CompletionBadge {
        state,
        files_changed,
        lines_added,
        lines_removed,
        verify_label,
        proof_sha256: None,
        diagnostic_summary: None,
    });
    Some((badge, has_fail))
}

/// The runtime's delivery report, read quietly: "DONE" becomes one compact
/// Proof-of-Work badge line in the success colour (not a shouted heading), blank
/// lines go, and section names are muted labels with their content indented under them.
pub(super) fn delivery_lines(text: &str, p: Palette) -> Vec<Line<'static>> {
    const HEADINGS: [&str; 8] = [
        "Changed",
        "Verified",
        "Behaviour",
        "Review",
        "Risk",
        "Contract",
        "Checkpoint",
        "Next",
    ];
    let badge = summarize_delivery_badge(text);
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if index == 0 {
            out.push(if trimmed == "DONE" {
                if let Some((label, is_fail)) = &badge {
                    let fg = if *is_fail { p.error } else { p.success };
                    Line::styled(label.clone(), Style::new().fg(fg))
                } else {
                    Line::styled("✓ Done".to_owned(), Style::new().fg(p.success))
                }
            } else {
                Line::styled(
                    line.to_owned(),
                    Style::new().fg(p.accent).add_modifier(Modifier::BOLD),
                )
            });
            continue;
        }
        let style = if HEADINGS.contains(&trimmed) {
            Style::new().fg(p.muted)
        } else if trimmed.starts_with('✓') {
            Style::new().fg(p.success)
        } else if trimmed.starts_with('✗') {
            Style::new().fg(p.error)
        } else if trimmed.starts_with('×') || trimmed.starts_with('⚠') {
            Style::new().fg(p.accent)
        } else {
            Style::new()
        };
        let indent = if HEADINGS.contains(&trimmed) {
            "  "
        } else {
            "    "
        };
        out.push(Line::styled(format!("{indent}{trimmed}"), style));
    }
    out
}

/// Minimal frameless header matching Codex & Claude Code:
/// ● Aria Code v0.171.0
///   qwen2.5:7b · Ollama · ~/Desktop/aria-code · main
pub(super) fn card_identity_lines(app: &App, p: Palette, width: usize) -> Vec<Line<'static>> {
    let mut parts = Vec::new();
    let mut model = display_model(&app.model);
    if !app.provider.is_empty() {
        let provider = display_provider(&app.provider);
        model = if model.is_empty() {
            provider
        } else {
            format!("{model} · {provider}")
        };
    }
    if !model.is_empty() {
        parts.push(model);
    }
    let dir = workspace_tail(
        &home_short(&app.workspace),
        width.saturating_sub(24).max(16),
    );
    if !dir.is_empty() {
        parts.push(dir);
    }
    if app.home_workspace {
        parts.push(app.tr("home folder", "主目录").to_owned());
    } else if !app.branch.is_empty() {
        parts.push(app.branch.clone());
    }

    let ink = if app.theme == "light" {
        ratatui::style::Color::Rgb(20, 22, 26)
    } else {
        ratatui::style::Color::Rgb(245, 246, 248)
    };
    let dot_color = match app.mascot_pose() {
        super::robot::MascotPose::Alert => p.warn,
        _ => ink,
    };

    vec![
        Line::from(vec![
            Span::styled("● ", Style::new().fg(dot_color)),
            Span::styled("Aria Code", Style::new().fg(ink).bold()),
            Span::styled(format!(" v{}", app.version), Style::new().fg(p.muted)),
        ]),
        Line::styled(
            fit(&format!("  {}", parts.join(" · ")), width),
            Style::new().fg(p.muted),
        ),
    ]
}

/// Name, model, and directory: the three lines beside Claude Code's mascot.
pub(super) fn identity_lines(app: &App, p: Palette, width: usize) -> Vec<Line<'static>> {
    let mut model = display_model(&app.model);
    if !app.provider.is_empty() {
        let provider = display_provider(&app.provider);
        model = if model.is_empty() {
            provider
        } else {
            format!("{model} · {provider}")
        };
    }
    let home = if app.home_workspace {
        format!(" · {}", app.tr("home folder", "主目录"))
    } else {
        String::new()
    };
    let branch = if app.home_workspace || app.branch.is_empty() {
        String::new()
    } else {
        format!(" · {}", app.branch)
    };
    let place = workspace_tail(
        &home_short(&app.workspace),
        width.saturating_sub(home.width() + branch.width()),
    );
    let mut place_line = vec![Span::styled(
        place,
        if app.home_workspace {
            Style::new().fg(p.warn)
        } else {
            Style::new().fg(p.muted)
        },
    )];
    if app.home_workspace {
        place_line.push(Span::styled(home, Style::new().fg(p.warn)));
    } else if !branch.is_empty() {
        place_line.push(Span::styled(branch, Style::new().fg(p.muted)));
    }
    vec![
        Line::from(vec![
            Span::styled("● ", Style::new().fg(p.muted)),
            Span::styled("Aria Code", Style::new().bold()),
            Span::styled(format!(" v{}", app.version), Style::new().fg(p.muted)),
        ]),
        Line::styled(model, Style::new().fg(p.muted)),
        Line::from(place_line),
    ]
}

/// Lightweight startup tips shown above the fold while the conversation is empty.
pub(super) fn welcome_lines(app: &App, p: Palette) -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled(
                app.tr(
                    "Ready — ask anything, or type ",
                    "已就绪 — 可直接提问，或输入 ",
                ),
                Style::new().bold(),
            ),
            Span::styled("/help", Style::new().fg(p.assistant).bold()),
            Span::styled(
                app.tr(" for commands.", " 查看全部命令。"),
                Style::new().bold(),
            ),
        ]),
        Line::from(vec![
            Span::styled(
                app.tr("Switch with ", "切换模型 "),
                Style::new().fg(p.muted),
            ),
            Span::styled("/model", Style::new().fg(p.assistant)),
            Span::styled(
                app.tr(" · sessions ", " · 恢复会话 "),
                Style::new().fg(p.muted),
            ),
            Span::styled("/resume", Style::new().fg(p.assistant)),
            Span::styled(
                app.tr(" · files ", " · 引用文件 "),
                Style::new().fg(p.muted),
            ),
            Span::styled("@file", Style::new().fg(p.assistant)),
        ]),
        Line::from(vec![
            Span::styled(app.tr("Press ", "按 "), Style::new().fg(p.muted)),
            Span::styled("Ctrl+O", Style::new().fg(p.assistant)),
            Span::styled(
                app.tr(" for details · ", " 展开执行细节 · 按 "),
                Style::new().fg(p.muted),
            ),
            Span::styled("F1", Style::new().fg(p.assistant)),
            Span::styled(
                app.tr(" for shortcuts", " 查看快捷键"),
                Style::new().fg(p.muted),
            ),
        ]),
    ]
}

/// Model, place, and what a later action is allowed to do, fitted to one row.
pub(super) fn session_line(app: &App, p: Palette, width: usize) -> Line<'static> {
    let mut model = display_model(&app.model);
    if !app.provider.is_empty() {
        let provider = display_provider(&app.provider);
        if model.is_empty() {
            model = provider;
        } else {
            model = format!("{model} · {provider}");
        }
    }
    let place = home_short(&app.workspace);
    let home = if app.home_workspace {
        format!(" · {}", app.tr("home folder", "主目录"))
    } else {
        String::new()
    };
    let branch = if app.home_workspace || app.branch.is_empty() {
        String::new()
    } else {
        format!(" · {}", app.branch)
    };
    let permission = permission_phrase(app);
    let tail = format!("{home}{branch} · {permission}");
    let lead = if model.is_empty() {
        String::new()
    } else {
        format!("{model} · ")
    };
    let place = workspace_tail(&place, width.saturating_sub(lead.width() + tail.width()));
    let mut spans = Vec::new();
    if !lead.is_empty() {
        spans.push(Span::raw(lead));
    }
    let place_style = if app.home_workspace {
        Style::new().fg(p.warn)
    } else {
        Style::new().fg(p.muted)
    };
    spans.push(Span::styled(place, place_style));
    if app.home_workspace {
        spans.push(Span::styled(home, Style::new().fg(p.warn)));
    } else if !branch.is_empty() {
        spans.push(Span::styled(branch, Style::new().fg(p.muted)));
    }
    spans.push(Span::styled(
        format!(" · {permission}"),
        Style::new().fg(p.muted),
    ));
    Line::from(spans)
}
