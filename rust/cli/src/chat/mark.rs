//! The Aria Code terminal mark: one optical particle cell for line prefixes and activity.
//!
//! Matches the 2B 32-QAM optical brand identity used on Desktop and Web: a single
//! monochrome focal point at rest that breathes smoothly through aperture sizes
//! while a turn runs. Every frame is one character wide so following text never jumps.

use ratatui::{
    style::{Color, Style},
    text::Span,
};

/// Default neutral optical ink used when callers do not pass a theme color.
pub const TEAL: Color = Color::Rgb(214, 217, 224);

/// Resting: a single calm focal dot.
pub const RESTING: &str = "•";

/// Working: smooth optical aperture pulse across one cell width.
/// Avoids `·` because the status bar uses it as a separator.
pub const BREATH: [&str; 6] = ["∘", "•", "◉", "●", "◉", "•"];

/// The mark at rest, for prefixing a line that is not working.
#[cfg(test)]
pub fn resting() -> Span<'static> {
    Span::styled(RESTING, Style::new().fg(TEAL))
}

/// The mark at `tick`, for a turn in progress. Wraps, so a caller may keep
/// counting without bounding the frame itself.
#[cfg(test)]
pub fn breathing(tick: usize) -> Span<'static> {
    Span::styled(BREATH[tick % BREATH.len()], Style::new().fg(TEAL))
}

/// The mark followed by its space, the way a line prefix is written.
pub fn prefix(tick: Option<usize>) -> Vec<Span<'static>> {
    prefix_colored(tick, TEAL)
}

/// The mark in an explicit theme colour (e.g. light/dark `p.assistant`).
pub fn prefix_colored(tick: Option<usize>, color: Color) -> Vec<Span<'static>> {
    let glyph = match tick {
        Some(t) => BREATH[t % BREATH.len()],
        None => RESTING,
    };
    vec![Span::styled(glyph, Style::new().fg(color)), Span::raw(" ")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_uses_the_neutral_optical_ink_color() {
        assert_eq!(TEAL, Color::Rgb(214, 217, 224));
        assert_eq!(resting().style.fg, Some(TEAL));
        assert_eq!(breathing(0).style.fg, Some(TEAL));
    }

    #[test]
    fn resting_is_the_single_focal_dot() {
        assert_eq!(resting().content, RESTING);
    }

    #[test]
    fn breathing_cycles_and_never_panics_on_a_running_count() {
        for tick in [0usize, 5, 6, 7, 1_000_000] {
            let span = breathing(tick);
            assert!(BREATH.contains(&span.content.as_ref()));
        }
        assert_eq!(breathing(0).content, breathing(BREATH.len()).content);
    }

    #[test]
    fn every_frame_is_one_cell_wide() {
        for frame in BREATH {
            assert_eq!(frame.chars().count(), 1);
        }
        assert_eq!(RESTING.chars().count(), 1);
    }

    #[test]
    fn the_frames_are_optical_dot_glyphs() {
        for frame in BREATH {
            assert!(
                "∘•◉●".contains(frame),
                "{frame} is not an optical dot glyph"
            );
        }
    }

    #[test]
    fn the_prefix_leaves_a_space_before_the_text() {
        let spans = prefix(None);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].content, " ");
    }

    #[test]
    fn a_working_prefix_differs_from_a_resting_one() {
        assert_ne!(prefix(Some(0))[0].content, prefix(Some(3))[0].content);
    }
}
