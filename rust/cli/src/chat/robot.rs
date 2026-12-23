//! Native cream-block mascot. Legacy span packets remain readable during
//! migration; the new runtime names a design instead of drawing it in Python.
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use serde_json::Value;

#[derive(Debug, Default)]
pub struct Robot(pub Vec<Line<'static>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MascotPose {
    Idle,
    Blink,
    LookLeft,
    LookRight,
    Happy,
    Alert,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineImageProtocol {
    None,
    Kitty,
    ITerm2,
}

const INLINE_MARK_DARK_PNG: &[u8] = include_bytes!("../../assets/aria-code-mark-dark.png");
const INLINE_MARK_LIGHT_PNG: &[u8] = include_bytes!("../../assets/aria-code-mark-light.png");

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
fn color(hex: &str) -> Option<Color> {
    let rgb = hex.strip_prefix('#')?;
    if rgb.len() != 6 || !rgb.is_ascii() {
        return None;
    }
    let rgb = u32::from_str_radix(rgb, 16).ok()?;
    Some(Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}
impl Robot {
    pub fn from_event(value: &Value) -> Self {
        if value["design"] == "cream-block-v2" {
            return Self::cream(value["theme"].as_str().unwrap_or("dark"), true);
        }
        let Some(rows) = value.as_array() else {
            return Self::default();
        };
        if rows.len() != 4 {
            return Self::default();
        }
        let mut lines = Vec::new();
        for row in rows {
            let Some(spans) = row.as_array() else {
                return Self::default();
            };
            if spans.len() > 16 {
                return Self::default();
            }
            let mut out = Vec::new();
            for span in spans {
                let Some(text) = span["text"].as_str() else {
                    return Self::default();
                };
                if text.chars().count() > 9 || text.chars().any(char::is_control) {
                    return Self::default();
                }
                let mut style = Style::default();
                let mut background = false;
                for part in span["style"].as_str().unwrap_or("").split_whitespace() {
                    if part == "on" {
                        background = true;
                        continue;
                    }
                    if let Some(color) = color(part) {
                        style = if background {
                            style.bg(color)
                        } else {
                            style.fg(color)
                        };
                    }
                }
                out.push(Span::styled(text.to_owned(), style));
            }
            let line = Line::from(out);
            if line.width() != 9 {
                return Self::default();
            }
            lines.push(line);
        }
        Self(lines)
    }

    pub fn cream(theme: &str, compact: bool) -> Self {
        if compact {
            return Self::compact_cream(theme);
        }
        let body = if theme == "light" {
            Color::Rgb(224, 214, 202)
        } else {
            Color::Rgb(244, 235, 228)
        };
        let face = Color::Rgb(14, 14, 14);
        let eye = Color::Rgb(255, 253, 245);
        let orange = Color::Rgb(249, 180, 103);
        let shadow = if theme == "light" {
            Color::Rgb(128, 120, 112)
        } else {
            Color::Rgb(156, 148, 139)
        };
        let leg = if theme == "light" {
            Color::Rgb(196, 186, 176)
        } else {
            Color::Rgb(213, 204, 195)
        };
        let (width, height) = (22, 18);
        let mut pixels = vec![vec![None; width]; height];
        let mut fill = |x: std::ops::Range<usize>, y: std::ops::Range<usize>, color| {
            for row in pixels.iter_mut().take(y.end).skip(y.start) {
                for pixel in row.iter_mut().take(x.end).skip(x.start) {
                    *pixel = Some(color);
                }
            }
        };
        // Stepped cap, inset black screen, two matching white eyes, amber ears.
        fill(3..19, 2..14, body);
        fill(4..18, 1..2, body);
        fill(5..17, 3..11, face);
        fill(1..3, 6..10, shadow);
        fill(19..21, 6..10, shadow);
        fill(2..3, 7..8, orange);
        fill(19..20, 7..8, orange);
        fill(7..9, 6..8, eye);
        fill(13..15, 6..8, eye);
        fill(3..19, 14..15, shadow);
        for col in [4, 8, 12, 16] {
            fill(col..col + 2, 15..18, leg);
            fill(col..col + 2, 17..18, shadow);
        }
        let stripe = 6;
        let stripe_columns = 4..18;
        let mut rows = Vec::new();
        for row in (0..height).step_by(2) {
            let mut spans = Vec::new();
            for (col, (&upper, &lower)) in pixels[row].iter().zip(&pixels[row + 1]).enumerate() {
                let (glyph, style) = match (upper, lower) {
                    (Some(a), Some(b)) if a == b => (" ", Style::new().bg(a)),
                    (Some(a), Some(b)) => ("▀", Style::new().fg(a).bg(b)),
                    (Some(a), None) => ("▀", Style::new().fg(a)),
                    (None, Some(b)) => ("▄", Style::new().fg(b)),
                    _ => (" ", Style::new()),
                };
                spans.push(if row / 2 == stripe && stripe_columns.contains(&col) {
                    // A one-eighth block keeps the bottom orange detail thin,
                    // instead of filling half a terminal row with orange.
                    Span::styled("▁", Style::new().fg(orange).bg(body))
                } else {
                    Span::styled(glyph, style)
                });
            }
            rows.push(Line::from(spans));
        }
        Self(rows)
    }

    /// Returns true when the active terminal supports crisp inline PNG graphics
    /// (Kitty, Ghostty, WezTerm, or iTerm2) for the full 2B 32-QAM optical mark.
    #[allow(dead_code)]
    pub fn supports_inline_image() -> bool {
        Self::inline_image_protocol() != InlineImageProtocol::None
    }

    /// Detects the inline image protocol supported by the current terminal.
    #[allow(dead_code)]
    pub fn inline_image_protocol() -> InlineImageProtocol {
        let term = std::env::var("TERM").unwrap_or_default();
        let prog = std::env::var("TERM_PROGRAM").unwrap_or_default();
        if std::env::var_os("KITTY_WINDOW_ID").is_some()
            || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
            || term.contains("kitty")
            || matches!(prog.as_str(), "ghostty" | "WezTerm")
        {
            InlineImageProtocol::Kitty
        } else if prog == "iTerm.app" {
            InlineImageProtocol::ITerm2
        } else {
            InlineImageProtocol::None
        }
    }

    /// Builds the terminal escape sequence that draws the transparent 2B 32-QAM
    /// optical mark inline over a `cols x rows` cell box.
    #[allow(dead_code)]
    pub fn inline_image_escape(
        theme: &str,
        proto: InlineImageProtocol,
        cols: u16,
        rows: u16,
    ) -> Option<String> {
        let png: &[u8] = if theme == "light" {
            INLINE_MARK_LIGHT_PNG
        } else {
            INLINE_MARK_DARK_PNG
        };
        let encoded = encode_base64(png);
        match proto {
            InlineImageProtocol::None => None,
            InlineImageProtocol::ITerm2 => Some(format!(
                "\x1b]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=1:{encoded}\x07"
            )),
            InlineImageProtocol::Kitty => {
                // Kitty graphics protocol recommends <= 4096-byte base64 chunks.
                let mut out = String::with_capacity(encoded.len() + 128);
                let chunks: Vec<&[u8]> = encoded.as_bytes().chunks(4096).collect();
                for (i, chunk) in chunks.iter().enumerate() {
                    let more = u8::from(i + 1 < chunks.len());
                    let payload = std::str::from_utf8(chunk).ok()?;
                    if i == 0 {
                        out.push_str(&format!(
                            "\x1b_Ga=T,f=100,c={cols},r={rows},q=2,m={more};{payload}\x1b\\"
                        ));
                    } else {
                        out.push_str(&format!("\x1b_Gm={more};{payload}\x1b\\"));
                    }
                }
                Some(out)
            }
        }
    }

    /// Three rows by nine columns (matching the compact welcome footprint):
    /// frameless minimal optical aperture for universal B fallback alongside
    /// modern inline 2B graphics. Zero box borders, zero clutter.
    fn compact_cream(theme: &str) -> Self {
        Self::compact_pose(theme, MascotPose::Idle)
    }

    /// Render a pose of the compact frameless optical dot (idle, breathing
    /// blink, subtle focal shift, happy brightness, or amber approval alert).
    pub fn compact_pose(theme: &str, pose: MascotPose) -> Self {
        let light = theme == "light";
        let halo = if light {
            Color::Rgb(156, 162, 174)
        } else {
            Color::Rgb(86, 92, 106)
        };
        let core = match (pose, light) {
            (MascotPose::Alert, true) => Color::Rgb(217, 119, 6),
            (MascotPose::Alert, false) => Color::Rgb(249, 180, 103),
            (MascotPose::Blink, true) => Color::Rgb(120, 126, 138),
            (MascotPose::Blink, false) => Color::Rgb(132, 138, 150),
            (_, true) => Color::Rgb(20, 22, 26),
            (_, false) => Color::Rgb(245, 246, 248),
        };
        let dot_glyph = match pose {
            MascotPose::Blink => "•",
            _ => "●",
        };
        let dot_col = match pose {
            MascotPose::LookLeft => 3,
            MascotPose::LookRight => 5,
            _ => 4,
        };
        let top = Line::from(vec![
            Span::raw("    "),
            Span::styled("∘", Style::new().fg(halo)),
            Span::raw("    "),
        ]);
        let mut mid_spans = Vec::with_capacity(9);
        for c in 0..9usize {
            if c == dot_col {
                mid_spans.push(Span::styled(dot_glyph, Style::new().fg(core)));
            } else if c == dot_col.saturating_sub(2) || c == dot_col + 2 {
                mid_spans.push(Span::styled("∘", Style::new().fg(halo)));
            } else {
                mid_spans.push(Span::raw(" "));
            }
        }
        let mid = Line::from(mid_spans);
        let bot = Line::from(vec![
            Span::raw("    "),
            Span::styled("∘", Style::new().fg(halo)),
            Span::raw("    "),
        ]);
        Self(vec![top, mid, bot])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_reference_has_four_separate_feet_and_thin_amber_detail() {
        for theme in ["light", "dark"] {
            let robot = Robot::cream(theme, false);
            assert_eq!(robot.0.len(), 9);
            assert!(robot.0.iter().all(|row| row.width() == 22));
            let feet = &robot.0[8].spans;
            let shadow = Some(if theme == "light" {
                Color::Rgb(128, 120, 112)
            } else {
                Color::Rgb(156, 148, 139)
            });
            let mut groups = 0;
            let mut inside = false;
            for span in feet {
                let leg = span.style.bg == shadow;
                if leg && !inside {
                    groups += 1;
                }
                inside = leg;
            }
            assert_eq!(groups, 4);
            assert_eq!(robot.0[6].spans[4].content, "▁");
            assert_eq!(
                robot.0[6].spans[4].style.fg,
                Some(Color::Rgb(249, 180, 103))
            );
            assert_eq!(
                robot.0[3].spans[7].style.bg,
                Some(Color::Rgb(255, 253, 245))
            );
            let mark = Robot::cream(theme, true);
            assert_eq!(mark.0.len(), 3);
            assert!(mark.0.iter().all(|row| row.width() == 9));
        }
    }
    #[test]
    fn compact_optical_mark_keeps_three_by_nine_footprint() {
        for theme in ["light", "dark"] {
            let mark = Robot::from_event(&serde_json::json!({
                "design": "cream-block-v2", "theme": theme
            }));
            assert_eq!(mark.0.len(), 3);
            assert!(mark.0.iter().all(|row| row.width() == 9));
            let rendered: String = mark
                .0
                .iter()
                .flat_map(|row| row.spans.iter().map(|s| s.content.as_ref()))
                .collect();
            assert!(rendered.contains('●'), "missing focal dot in {rendered:?}");
            assert!(
                !rendered.contains('╭') && !rendered.contains('│'),
                "unexpected border in {rendered:?}"
            );
        }
    }
    #[test]
    fn inline_image_encoder_supports_kitty_and_iterm2() {
        assert_eq!(encode_base64(b"Aria"), "QXJpYQ==");
        assert_eq!(&INLINE_MARK_DARK_PNG[..4], b"\x89PNG");
        assert_eq!(&INLINE_MARK_LIGHT_PNG[..4], b"\x89PNG");
        assert!(Robot::inline_image_escape("dark", InlineImageProtocol::None, 6, 3).is_none());
        let kitty = Robot::inline_image_escape("dark", InlineImageProtocol::Kitty, 6, 3).unwrap();
        assert!(kitty.starts_with("\x1b_Ga=T,f=100,c=6,r=3,q=2,m="));
        assert!(kitty.contains("m=0;"));
        let iterm = Robot::inline_image_escape("light", InlineImageProtocol::ITerm2, 6, 3).unwrap();
        assert!(iterm.starts_with("\x1b]1337;File=inline=1;width=6;height=3;"));
        assert!(iterm.ends_with('\x07'));
    }
    #[test]
    fn spans_keep_exact_glyphs_and_foreground_background() {
        let value = serde_json::json!([
            [{"style":"#F4EBE4 on #0E0E0E", "text":"▗▛▀▀▀▀▀▜▖"}],
            [{"style":"#F9B467 on #0E0E0E", "text":"▌▌▗▖ ▗▖▐▐"}],
            [{"style":"on #0E0E0E", "text":"▐▙▄▄▄▄▄▟▌"}],
            [{"style":"#B6ADA4 on #D5CCC3", "text":"▝▀▀▀▀▀▀▀▘"}]
        ]);
        let robot = Robot::from_event(&value);
        assert_eq!(robot.0.len(), 4);
        assert_eq!(robot.0[1].spans[0].content, "▌▌▗▖ ▗▖▐▐");
        assert_eq!(
            robot.0[1].spans[0].style.fg,
            Some(Color::Rgb(249, 180, 103))
        );
        assert_eq!(robot.0[1].spans[0].style.bg, Some(Color::Rgb(14, 14, 14)));
        assert_eq!(robot.0[2].spans[0].style.fg, None);
        assert!(
            Robot::from_event(&serde_json::json!([[{"text":"\u{001b}"}]]))
                .0
                .is_empty()
        );
    }
}
