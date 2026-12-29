use ratatui::style::Color;

/// Text colours only. The mascot has its own palette.
#[derive(Clone, Copy)]
pub struct Palette {
    pub accent: Color,
    pub muted: Color,
    pub border: Color,
    pub info: Color,
    pub assistant: Color,
    pub success: Color,
    pub error: Color,
    pub warn: Color,
    pub code_bg: Color,
    pub user_bg: Color,
    pub selection_fg: Color,
}

pub fn resolve(theme: &str) -> String {
    for candidate in [
        std::env::var("ARIA_THEME").unwrap_or_default(),
        theme.into(),
    ] {
        if candidate == "light" || candidate == "dark" {
            return candidate;
        }
    }
    if let Ok(colors) = std::env::var("COLORFGBG") {
        if let Some(background) = colors.rsplit(';').next().and_then(|v| v.parse::<u8>().ok()) {
            return if background >= 7 { "light" } else { "dark" }.into();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .stderr(std::process::Stdio::null())
            .output()
        {
            return if output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == "Dark"
            {
                "dark"
            } else {
                "light"
            }
            .into();
        }
    }
    "dark".into()
}
impl Palette {
    pub fn for_theme(theme: &str) -> Self {
        if theme == "light" {
            Self {
                accent: Color::Rgb(24, 28, 36),
                muted: Color::Rgb(79, 86, 96),
                border: Color::Rgb(216, 220, 227),
                info: Color::Rgb(37, 78, 143),
                assistant: Color::Rgb(51, 65, 85),
                success: Color::Rgb(22, 108, 60),
                error: Color::Rgb(177, 38, 38),
                warn: Color::Rgb(138, 82, 0),
                code_bg: Color::Rgb(243, 244, 246),
                user_bg: Color::Rgb(239, 241, 245),
                selection_fg: Color::White,
            }
        } else {
            Self {
                accent: Color::Rgb(218, 224, 234),
                muted: Color::Rgb(180, 186, 196),
                border: Color::Rgb(58, 63, 75),
                info: Color::Rgb(138, 180, 248),
                assistant: Color::Rgb(148, 163, 184),
                success: Color::Rgb(125, 190, 120),
                error: Color::Rgb(240, 115, 115),
                warn: Color::Rgb(240, 186, 84),
                code_bg: Color::Rgb(32, 32, 32),
                user_bg: Color::Rgb(34, 37, 43),
                selection_fg: Color::Black,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color) -> f64 {
        let Color::Rgb(r, g, b) = color else {
            panic!("text palette must use explicit RGB colours")
        };
        let linear = |byte: u8| {
            let c = f64::from(byte) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    #[test]
    fn text_is_readable_on_the_supported_light_and_dark_backgrounds() {
        for (theme, background) in [
            ("light", Color::Rgb(255, 255, 255)),
            ("dark", Color::Rgb(14, 14, 14)),
        ] {
            let p = Palette::for_theme(theme);
            for foreground in [
                p.accent,
                p.muted,
                p.info,
                p.assistant,
                p.success,
                p.error,
                p.warn,
            ] {
                let (a, b) = (luminance(foreground), luminance(background));
                assert!(
                    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                    "{theme}: {foreground:?}"
                );
            }
        }
    }
}
