#![allow(dead_code)]

//! PDF text, visual page, and OCR validation & formatting helpers.
//!
//! Ported from `go/runtime/pdf_text.go`. Enforces 32 MiB input cap, `%PDF-`
//! magic header, 6-page visual cap, 20-page OCR cap, OCR language validation,
//! and bounded output capture.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

pub const PDF_MAX_INPUT_BYTES: usize = 32 << 20;
pub const PDF_VISUAL_MAX_PAGES: usize = 6;
pub const PDF_OCR_MAX_PAGES: usize = 20;
pub const DEFAULT_OCR_LANGUAGE: &str = "eng+chi_sim+chi_tra";

fn ocr_lang_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z_]+(?:\+[a-z_]+)*$").expect("valid regex"))
}

pub fn validate_pdf_input(input: &[u8]) -> Result<(), String> {
    if input.len() > PDF_MAX_INPUT_BYTES {
        return Err("PDF exceeds 32 MiB input limit".to_string());
    }
    if !input.starts_with(b"%PDF-") {
        return Err("invalid PDF header".to_string());
    }
    Ok(())
}

pub fn validate_ocr_language(raw: &str) -> Result<String, String> {
    let lang = if raw.trim().is_empty() {
        DEFAULT_OCR_LANGUAGE
    } else {
        raw.trim()
    };
    if lang.len() > 80 || !ocr_lang_re().is_match(lang) {
        return Err("invalid OCR language".to_string());
    }
    Ok(lang.to_string())
}

pub fn check_ocr_languages_installed(
    requested: &str,
    tesseract_list_langs_output: &str,
) -> Result<(), String> {
    let installed: HashSet<&str> = tesseract_list_langs_output
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    for lang in requested.split('+') {
        if !installed.contains(lang) {
            return Err(format!(
                "OCR language data missing: {lang}; install it or explicitly choose another ocr_language"
            ));
        }
    }
    Ok(())
}

pub fn split_pdf_pages(text: &str) -> Vec<String> {
    text.strip_suffix('\x0c')
        .unwrap_or(text)
        .split('\x0c')
        .map(str::to_string)
        .collect()
}

pub fn format_ocr_page(language: &str, ocr_text: &str) -> Option<String> {
    if ocr_text.trim().is_empty() {
        return None;
    }
    Some(format!(
        "[OCR: {language}; may contain recognition errors]\n{ocr_text}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_pdf_header_and_size() {
        assert!(validate_pdf_input(b"%PDF-1.7\n...").is_ok());
        assert!(validate_pdf_input(b"NOTPDF").is_err());
    }

    #[test]
    fn validates_and_checks_ocr_languages() {
        assert_eq!(
            validate_ocr_language("").expect("default"),
            DEFAULT_OCR_LANGUAGE
        );
        assert!(validate_ocr_language("eng+chi_sim").is_ok());
        assert!(validate_ocr_language("eng; rm -rf /").is_err());

        let available =
            "List of available languages in \"/usr/share/tessdata/\" (2):\neng\nchi_sim\n";
        assert!(check_ocr_languages_installed("eng+chi_sim", available).is_ok());
        assert!(check_ocr_languages_installed("eng+jpn", available)
            .expect_err("missing jpn")
            .contains("OCR language data missing: jpn"));
    }

    #[test]
    fn splits_pages_and_formats_ocr_notice() {
        let pages = split_pdf_pages("page1\x0cpage2\x0c");
        assert_eq!(pages, vec!["page1", "page2"]);
        assert_eq!(
            format_ocr_page("eng", "hello").as_deref(),
            Some("[OCR: eng; may contain recognition errors]\nhello")
        );
        assert!(format_ocr_page("eng", "   ").is_none());
    }
}
