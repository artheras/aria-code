//! Keyboard input handling and OSC 52 clipboard encoding for the chat TUI.

use super::app::App;
use super::editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{json, Value};

/// The OSC 52 sequence that puts text on the terminal's clipboard.
pub(crate) fn osc52(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                encoded.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                encoded.push('=');
            }
        }
    }
    format!("\x1b]52;c;{encoded}\x07")
}

pub(super) fn key_request(app: &mut App, key: KeyEvent) -> Option<Value> {
    let request = key_request_inner(app, key);
    app.sync_popup();
    // Typing an `@file` asks the runtime for matches as you go.
    if request.is_none() && app.wants_reference_lookup() {
        app.file_asked = app.editor.text().to_owned();
        return Some(
            aria_protocol::Request::Complete {
                session_id: &app.session,
                text: app.editor.text(),
            }
            .into_value(),
        );
    }
    request
}

fn key_request_inner(app: &mut App, key: KeyEvent) -> Option<Value> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if key.code == KeyCode::F(1) {
        app.help = !app.help;
        return None;
    }
    if app.help {
        if key.code == KeyCode::Esc {
            app.help = false;
        }
        return None;
    }
    if ctrl && key.code == KeyCode::Char('o') {
        app.details = !app.details;
        return None;
    }
    if let Some(d) = app.dialog.as_mut().filter(|d| d.picker) {
        match key.code {
            KeyCode::Up => d.step(-1),
            KeyCode::Down => d.step(1),
            KeyCode::PageUp => d.step(-8),
            KeyCode::PageDown => d.step(8),
            KeyCode::Enter => {
                if d.visible().contains(&d.selected) {
                    return app.respond(None);
                }
            }
            // Esc clears the search first; with nothing typed it closes the picker.
            KeyCode::Esc if !d.filter.is_empty() => {
                d.filter.clear();
                d.refilter();
            }
            KeyCode::Esc => return app.respond(Some(-1)),
            KeyCode::Char('c') if ctrl => return app.respond(Some(-1)),
            KeyCode::Char('u') if ctrl => {
                d.filter.clear();
                d.refilter();
            }
            KeyCode::Backspace => {
                d.filter.pop();
                d.refilter();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                d.filter.push(c);
                d.refilter();
            }
            _ => (),
        }
        return None;
    }
    if let Some(d) = app.dialog.as_mut() {
        match key.code {
            KeyCode::PageUp => {
                d.context_scroll = d.context_scroll.saturating_sub(5);
                return None;
            }
            KeyCode::PageDown => {
                d.context_scroll = d
                    .context_scroll
                    .saturating_add(5)
                    .min(d.context_max_scroll.get());
                return None;
            }
            _ => (),
        }
        if key.code == KeyCode::Esc || (ctrl && key.code == KeyCode::Char('c')) {
            if d.choices.is_empty() {
                return app.cancel();
            }
            return app.respond(Some(-1));
        }
        if !d.choices.is_empty() {
            match key.code {
                KeyCode::Up => d.selected = d.selected.saturating_sub(1),
                KeyCode::Down => d.selected = (d.selected + 1).min(d.choices.len() - 1),
                KeyCode::Enter => return app.respond(None),
                KeyCode::Char(c) => {
                    let choice = d.shortcuts[c.to_string()]
                        .as_i64()
                        .or_else(|| c.to_digit(10).map(|i| i64::from(i) - 1));
                    if let Some(i) = choice.filter(|i| *i >= 0 && (*i as usize) < d.choices.len()) {
                        return app.respond(Some(i));
                    }
                }
                _ => (),
            }
            return None;
        }
        if key.code == KeyCode::Enter && !alt && !key.modifiers.contains(KeyModifiers::SHIFT) {
            return app.respond(None);
        }
        edit(&mut d.editor, key);
        return None;
    }
    // The command list that opens on `/` takes the arrow keys, Tab, Enter and
    // Esc while it is showing; everything else types as usual.
    if !app.popup_rows().0.is_empty() && !ctrl && !alt {
        match key.code {
            KeyCode::Up => {
                app.popup_move(false);
                return None;
            }
            KeyCode::Down => {
                app.popup_move(true);
                return None;
            }
            KeyCode::Tab => {
                app.popup_accept();
                return None;
            }
            // Enter fills in the highlighted command rather than running it, so a
            // partly typed `/mo` cannot run the wrong thing; a second Enter runs it.
            KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                // Already the highlighted command, in full: Enter runs it.
                let (items, files) = app.popup_rows();
                let typed = app.editor.text().to_owned();
                let highlighted = items.get(app.popup_index).map(|(name, _)| name.as_str());
                // A file is always filled in, never sent: Enter on `@src/` must not submit.
                if (files || highlighted != Some(typed.as_str())) && app.popup_accept() {
                    return None;
                }
            }
            KeyCode::Esc => {
                app.popup_dismissed = Some(app.editor.text().to_owned());
                return None;
            }
            _ => (),
        }
    }
    match key.code {
        KeyCode::Esc => {
            if app.turn.is_some() {
                return app.cancel();
            }
            app.scroll = 0;
        }
        KeyCode::Char('c') if ctrl => {
            if app.turn.is_some() {
                return app.cancel();
            }
            app.editor.clear();
        }
        KeyCode::Char('d') if ctrl && app.editor.is_empty() => {
            return Some(json!({"type":"shutdown","protocol":1}))
        }
        KeyCode::Enter if !alt && !key.modifiers.contains(KeyModifiers::SHIFT) => {
            return app.submit()
        }
        KeyCode::BackTab => {
            if app.ready && app.turn.is_none() {
                app.next_turn += 1;
                let id = format!("turn-{}", app.next_turn);
                app.turn = Some(id.clone());
                let next_mode =
                    if matches!(app.permission.as_str(), "workspace-write" | "accept-edits") {
                        "read-only"
                    } else {
                        "workspace-write"
                    };
                app.permission = next_mode.into();
                app.status = if next_mode == "workspace-write" {
                    app.tr("Write mode ON", "写入模式已开启").into()
                } else {
                    app.tr("Read-only mode", "只读保护模式").into()
                };
                return Some(json!({
                    "protocol": 1,
                    "type": "turn.submit",
                    "turn_id": id,
                    "text": format!("/write-mode {}", if next_mode == "workspace-write" { "on" } else { "off" }),
                }));
            }
        }
        KeyCode::Up if app.turn.is_some() && app.editor.is_empty() && !app.queued.is_empty() => {
            if let Some(last) = app.queued.pop_back() {
                app.editor.insert(&last);
                return None;
            }
        }
        KeyCode::Tab => {
            if app.ready && app.turn.is_some() {
                let text = app.editor.text().trim();
                if !text.is_empty() && !text.starts_with('/') {
                    let steer_msg = app.editor.take();
                    let steer_msg = steer_msg.trim().to_owned();
                    app.add("user", &format!("[steer] {steer_msg}"), false);
                    app.scroll = 0;
                    return Some(
                        aria_protocol::Request::Steer {
                            turn_id: app.turn.as_deref(),
                            text: &steer_msg,
                        }
                        .into_value(),
                    );
                }
            }
            if app.ready
                && app.reference_completion
                && app.turn.is_none()
                && app.editor.at_end()
                && app.editor.text().contains('@')
            {
                return Some(
                    aria_protocol::Request::Complete {
                        session_id: &app.session,
                        text: app.editor.text(),
                    }
                    .into_value(),
                );
            }
            app.complete();
        }
        KeyCode::PageUp => app.scroll = app.scroll.saturating_add(10),
        KeyCode::PageDown => app.scroll = app.scroll.saturating_sub(10),
        _ => {
            if matches!(key.code, KeyCode::Char(_)) && !ctrl {
                app.scroll = 0;
            }
            edit(&mut app.editor, key);
        }
    }
    None
}

pub(super) fn edit(editor: &mut editor::Editor, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Enter | KeyCode::Char('j') if key.code == KeyCode::Enter || ctrl => {
            editor.insert("\n")
        }
        KeyCode::Char('u') if ctrl => editor.kill_before(),
        KeyCode::Char('k') if ctrl => editor.kill_after(),
        KeyCode::Char('w') if ctrl => editor.kill_word(),
        KeyCode::Char('a') if ctrl => editor.home(),
        KeyCode::Char('e') if ctrl => editor.end(),
        KeyCode::Char('d') if ctrl => editor.delete(),
        KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => editor.kill_word(),
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left => editor.left(),
        KeyCode::Right => editor.right(),
        KeyCode::Home => editor.home(),
        KeyCode::End => editor.end(),
        KeyCode::Up => {
            if !editor.up() {
                editor.history_prev();
            }
        }
        KeyCode::Down => {
            if !editor.down() {
                editor.history_next();
            }
        }
        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
            editor.insert(&c.to_string())
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_tab_steers_and_up_pulls_queued_message_back() {
        let mut app = App {
            ready: true,
            turn: Some("turn-1".into()),
            ..App::default()
        };
        app.editor.insert("also check edge cases");
        let req = key_request(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("Tab while busy emits turn.steer");
        assert_eq!(req["type"], "turn.steer");
        assert_eq!(req["text"], "also check edge cases");
        assert!(app.editor.is_empty());

        app.queued.push_back("follow-up task".into());
        let pulled = key_request(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert!(pulled.is_none());
        assert_eq!(app.editor.text(), "follow-up task");
        assert!(app.queued.is_empty());
    }
}
