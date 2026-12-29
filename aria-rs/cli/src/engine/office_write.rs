//! Zero-dependency OOXML generator (`export_xlsx`, `export_docx`, `export_pptx`),
//! migrated from Go `xlsx_write.go` & `office_deliverables.go`.
//!
//! Uses `flate2::write::DeflateEncoder` + `flate2::Crc` (already in `aria-native`)
//! to emit valid standard ZIP/OOXML archives without adding external crates.

use flate2::{write::DeflateEncoder, Compression, Crc};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::Path;

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Write a standard ZIP archive from `(archive_path, bytes)` entries using DEFLATE.
pub fn write_zip_entries(entries: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    struct CdRecord {
        name: Vec<u8>,
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        local_offset: u32,
    }

    let mut out = Vec::new();
    let mut cd = Vec::new();

    for (name_str, data) in entries {
        let name = name_str.as_bytes();
        let mut crc_hasher = Crc::new();
        crc_hasher.update(data);
        let crc = crc_hasher.sum();

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data)
            .map_err(|e| format!("DEFLATE error for `{name_str}`: {e}"))?;
        let comp = enc
            .finish()
            .map_err(|e| format!("DEFLATE finish error for `{name_str}`: {e}"))?;

        let local_offset = out.len() as u32;
        let comp_size = comp.len() as u32;
        let uncomp_size = data.len() as u32;

        // Local file header (30 bytes + name)
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // method 8 = DEFLATE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name);
        out.extend_from_slice(&comp);

        cd.push(CdRecord {
            name: name.to_vec(),
            crc,
            comp_size,
            uncomp_size,
            local_offset,
        });
    }

    let cd_offset = out.len() as u32;
    for rec in &cd {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5421u16.to_le_bytes());
        out.extend_from_slice(&rec.crc.to_le_bytes());
        out.extend_from_slice(&rec.comp_size.to_le_bytes());
        out.extend_from_slice(&rec.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(rec.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&rec.local_offset.to_le_bytes());
        out.extend_from_slice(&rec.name);
    }

    let cd_size = (out.len() as u32) - cd_offset;
    let count = cd.len() as u16;
    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}

fn col_name(mut idx: usize) -> String {
    let mut name = String::new();
    loop {
        let rem = idx % 26;
        name.insert(0, (b'A' + rem as u8) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    name
}

fn sanitize_sheet_name(raw: &str, idx: usize, used: &mut HashSet<String>) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned();
    let mut base: String = if cleaned.is_empty() {
        format!("Sheet{}", idx + 1)
    } else {
        cleaned.chars().take(31).collect()
    };
    let mut candidate = base.clone();
    let mut suffix = 2usize;
    while used.contains(&candidate.to_ascii_lowercase()) {
        let tag = format!("_{suffix}");
        let keep = 31usize.saturating_sub(tag.len());
        base = base.chars().take(keep).collect();
        candidate = format!("{base}{tag}");
        suffix += 1;
    }
    used.insert(candidate.to_ascii_lowercase());
    candidate
}

enum XlsxCell {
    Blank,
    Number(f64, NumberFormat, u32),
    Boolean(bool),
    Text(String, u32),
    Formula(String, u32, Option<serde_json::Number>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumberFormat {
    General,
    Usd,
    Cny,
    Integer,
    Decimal,
    Percent,
    Multiple,
    Date,
    Eur,
    Gbp,
}

const FINANCIAL_FORMATS: [&str; 9] = [
    "$#,##0.00;($#,##0.00);\"-\"",
    "\"¥\"#,##0.00;(\"¥\"#,##0.00);\"-\"",
    "#,##0;(#,##0);\"-\"",
    "#,##0.00;(#,##0.00);\"-\"",
    "0.00%",
    "0.0\"x\"",
    "yyyy-mm-dd",
    "\"€\"#,##0.00;(\"€\"#,##0.00);\"-\"",
    "\"£\"#,##0.00;(\"£\"#,##0.00);\"-\"",
];

// Header, input, ordinary formula and cross-sheet formula fonts are independent
// of number formatting: a formatted currency cell can still be a green link.
const NUMBER_FONTS: [u32; 4] = [0, 2, 3, 4];
const AUDIT_LABEL_FONT: u32 = 5;
const AUDIT_LABEL_STYLE: u32 = (5 + FINANCIAL_FORMATS.len() * NUMBER_FONTS.len()) as u32;

fn value_style(fmt: NumberFormat, font: u32) -> u32 {
    if fmt == NumberFormat::General {
        return font;
    }
    let index = NUMBER_FONTS
        .iter()
        .position(|&candidate| candidate == font)
        .unwrap_or(0);
    5 + (fmt as u32 - 1) * NUMBER_FONTS.len() as u32 + index as u32
}

// Keep native style IDs stable; host compatibility styles come after them.
const HOST_STYLE_START: u32 = AUDIT_LABEL_STYLE + 1;
const FORMATS: [NumberFormat; 10] = [
    NumberFormat::General,
    NumberFormat::Usd,
    NumberFormat::Cny,
    NumberFormat::Integer,
    NumberFormat::Decimal,
    NumberFormat::Percent,
    NumberFormat::Multiple,
    NumberFormat::Date,
    NumberFormat::Eur,
    NumberFormat::Gbp,
];
// (font, fill, border): plain, blue input, black formula, green link,
// emphasized total, warning, header, striped ordinary text, striped numeric styles.
const HOST_DECOR: [(u32, u32, u32); 11] = [
    (0, 0, 1),
    (2, 0, 1),
    (3, 0, 1),
    (4, 0, 1),
    (5, 4, 2),
    (6, 5, 1),
    (1, 2, 1),
    (0, 3, 1),
    (2, 3, 1),
    (3, 3, 1),
    (4, 3, 1),
];

fn host_style(base: u32, cell: &Value, summary: bool, striped: bool) -> u32 {
    let (fmt, default_role) = if base < 5 {
        (0, base.saturating_sub(1))
    } else {
        let idx = base - 5;
        (1 + idx / 4, idx % 4)
    };
    let role = cell
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bold = cell.get("bold").and_then(Value::as_bool).unwrap_or(false);
    let role = match role.as_str() {
        "warning" => 5,
        "header" => 6,
        _ if summary || bold || role == "total" => 4,
        "input" => 1,
        "link" => 3,
        "formula" => 2,
        "" => default_role,
        _ => 0,
    };
    let group = if striped && role < 4 { 7 + role } else { role };
    HOST_STYLE_START + group * FORMATS.len() as u32 + fmt
}

fn xlsx_styles_xml(host: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );
    let _ = write!(out, r#"<numFmts count="{}">"#, FINANCIAL_FORMATS.len());
    for (index, format) in FINANCIAL_FORMATS.iter().enumerate() {
        let _ = write!(
            out,
            r#"<numFmt numFmtId="{}" formatCode="{}"/>"#,
            164 + index,
            xml_escape(format)
        );
    }
    out.push_str("</numFmts>");
    let _ = write!(out, r#"<fonts count="{}">"#, if host { 7 } else { 6 });
    out.push_str(concat!(
        r#"<font><sz val="11"/><color rgb="FF0F172A"/><name val="Calibri"/></font>"#,
        r#"<font><b/><sz val="11"/><color rgb="FFFFFFFF"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF0000FF"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF000000"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF008000"/><name val="Calibri"/></font>"#,
        r#"<font><b/><sz val="11"/><color rgb="FF0F172A"/><name val="Calibri"/></font>"#,
    ));
    if host {
        out.push_str(
            r#"<font><b/><sz val="11"/><color rgb="FFB91C1C"/><name val="Calibri"/></font>"#,
        );
    }
    let _ = write!(
        out,
        r#"</fonts><fills count="{}">"#,
        if host { 6 } else { 3 }
    );
    out.push_str(concat!(
        r#"<fill><patternFill patternType="none"/></fill>"#,
        r#"<fill><patternFill patternType="gray125"/></fill>"#,
        r#"<fill><patternFill patternType="solid"><fgColor rgb="FF1E293B"/></patternFill></fill>"#,
    ));
    if host {
        for color in ["FFF8FAFC", "FFEEF2FF", "FFFEF2F2"] {
            let _ = write!(
                out,
                r#"<fill><patternFill patternType="solid"><fgColor rgb="{color}"/><bgColor indexed="64"/></patternFill></fill>"#
            );
        }
    }
    let _ = write!(
        out,
        r#"</fills><borders count="{}"><border><left/><right/><top/><bottom/><diagonal/></border>"#,
        if host { 3 } else { 1 }
    );
    if host {
        out.push_str(concat!(
            r#"<border><left style="thin"><color rgb="FFE2E8F0"/></left><right style="thin"><color rgb="FFE2E8F0"/></right><top style="thin"><color rgb="FFE2E8F0"/></top><bottom style="thin"><color rgb="FFE2E8F0"/></bottom><diagonal/></border>"#,
            r#"<border><left style="thin"><color rgb="FFE2E8F0"/></left><right style="thin"><color rgb="FFE2E8F0"/></right><top style="thin"><color rgb="FF334155"/></top><bottom style="double"><color rgb="FF111827"/></bottom><diagonal/></border>"#,
        ));
    }
    out.push_str(concat!(
        r#"</borders>"#,
        r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
    ));
    let _ = write!(
        out,
        r#"<cellXfs count="{}">"#,
        HOST_STYLE_START
            + if host {
                (HOST_DECOR.len() * FORMATS.len()) as u32
            } else {
                0
            }
    );
    for font in 0..5 {
        let fill = if font == 1 { 2 } else { 0 };
        let apply_fill = if font == 1 { 1 } else { 0 };
        let _ = write!(
            out,
            r#"<xf numFmtId="0" fontId="{font}" fillId="{fill}" borderId="0" xfId="0" applyFont="1" applyFill="{apply_fill}"/>"#
        );
    }
    for index in 0..FINANCIAL_FORMATS.len() {
        for font in NUMBER_FONTS {
            let _ = write!(
                out,
                r#"<xf numFmtId="{}" fontId="{font}" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>"#,
                164 + index
            );
        }
    }
    let _ = write!(
        out,
        r#"<xf numFmtId="0" fontId="{AUDIT_LABEL_FONT}" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#
    );
    if host {
        for (font, fill, border) in HOST_DECOR {
            for fmt in FORMATS {
                let num = if fmt == NumberFormat::General {
                    0
                } else {
                    163 + fmt as u32
                };
                let num_on = u8::from(num != 0);
                let fill_on = u8::from(fill != 0);
                let _ = write!(
                    out,
                    r#"<xf numFmtId="{num}" fontId="{font}" fillId="{fill}" borderId="{border}" xfId="0" applyFont="1" applyFill="{fill_on}" applyBorder="1" applyNumberFormat="{num_on}"/>"#
                );
            }
        }
    }
    out.push_str(r#"</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#);
    out
}

fn effective_format(fmt: &str, inferred: NumberFormat) -> NumberFormat {
    let fmt = fmt.trim().to_ascii_lowercase();
    match fmt.as_str() {
        "" => inferred,
        "currency" | "money"
            if matches!(
                inferred,
                NumberFormat::Cny | NumberFormat::Eur | NumberFormat::Gbp
            ) =>
        {
            inferred
        }
        "currency" | "usd" | "money" | "$" => NumberFormat::Usd,
        "cny" | "rmb" | "yuan" | "¥" => NumberFormat::Cny,
        "eur" | "euro" | "€" => NumberFormat::Eur,
        "gbp" | "sterling" | "£" => NumberFormat::Gbp,
        "integer" | "int" | "#,##0" => NumberFormat::Integer,
        "decimal" | "float" | "number" | "#,##0.00" => NumberFormat::Decimal,
        "percent" | "percentage" | "pct" | "%" => NumberFormat::Percent,
        "multiple" | "x" => NumberFormat::Multiple,
        "date" | "yyyy-mm-dd" => NumberFormat::Date,
        "text" | "general" => NumberFormat::General,
        _ => inferred,
    }
}

fn has_financial_unit(fmt: NumberFormat) -> bool {
    matches!(
        fmt,
        NumberFormat::Usd
            | NumberFormat::Cny
            | NumberFormat::Eur
            | NumberFormat::Gbp
            | NumberFormat::Percent
            | NumberFormat::Multiple
            | NumberFormat::Date
    )
}

fn grouped_number(token: &str) -> Option<f64> {
    let unsigned = token.strip_prefix(['-', '+']).unwrap_or(token);
    let (whole, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(l, r)| (l, Some(r)));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if fraction.is_some_and(|f| !digits(f)) {
        return None;
    }
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if !digits(first)
        || (whole.contains(',') && first.len() > 3)
        || !groups.all(|g| g.len() == 3 && digits(g))
    {
        return None;
    }
    if token.contains(',') {
        token
            .replace(',', "")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
    } else {
        token.parse::<f64>().ok().filter(|v| v.is_finite())
    }
}

fn financial_scalar(s: &str) -> Option<(f64, NumberFormat)> {
    if let Some(raw) = s.strip_suffix('%') {
        return Some((grouped_number(raw)? / 100.0, NumberFormat::Percent));
    }
    if let Some(raw) = s.strip_suffix('x') {
        if !raw.contains(',') {
            return Some((grouped_number(raw)?, NumberFormat::Multiple));
        }
        return None;
    }
    let accounting = s.starts_with('(') && s.ends_with(')');
    let raw = if accounting {
        s[1..s.len() - 1].trim()
    } else {
        s
    };
    let sign = if raw.starts_with('-') {
        Some(-1.0)
    } else if raw.starts_with('+') {
        Some(1.0)
    } else {
        None
    };
    if accounting && sign.is_some() {
        return None;
    }
    let unsigned = if sign.is_some() {
        raw[1..].trim_start()
    } else {
        raw
    };
    let symbol = unsigned.chars().next().and_then(|c| {
        let format = match c {
            '$' => NumberFormat::Usd,
            '¥' => NumberFormat::Cny,
            '€' => NumberFormat::Eur,
            '£' => NumberFormat::Gbp,
            _ => return None,
        };
        Some((c, format))
    });
    if let Some((symbol, format)) = symbol {
        let token = unsigned[symbol.len_utf8()..].trim_start();
        if token.starts_with(['+', '-']) {
            return None;
        }
        let factor = if accounting {
            -1.0
        } else {
            sign.unwrap_or(1.0)
        };
        return Some((factor * grouped_number(token)?, format));
    }
    if accounting {
        return Some((-grouped_number(raw)?, NumberFormat::Decimal));
    }
    // Stock codes and other leading-zero identifiers must remain literal text.
    let bare = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    if bare.starts_with('0') && bare.len() > 1 && !bare.starts_with("0.") {
        return None;
    }
    let style = if raw.contains('.') {
        NumberFormat::Decimal
    } else {
        NumberFormat::Integer
    };
    Some((grouped_number(raw)?, style))
}

const EXCEL_ERROR_LITERALS: [&str; 7] = [
    "#REF!", "#DIV/0!", "#VALUE!", "#NAME?", "#NUM!", "#N/A", "#NULL!",
];

fn validate_xlsx_formula(raw: &str, allow_errors: bool) -> Result<&str, String> {
    let trimmed = raw.trim();
    let formula = trimmed.strip_prefix('=').unwrap_or(trimmed);
    if formula.is_empty() {
        return Err("empty Excel formula".into());
    }
    if !allow_errors {
        let upper = formula.to_ascii_uppercase();
        if let Some(error) = EXCEL_ERROR_LITERALS.iter().find(|&&e| upper.contains(e)) {
            return Err(format!(
                "formula {raw:?} contains Excel error literal {error}"
            ));
        }
    }
    let mut depth = 0usize;
    let mut string = false;
    let mut chars = formula.bytes().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            b'"' if string && chars.peek() == Some(&b'"') => {
                chars.next();
            }
            b'"' => string = !string,
            b'(' if !string => depth += 1,
            b')' if !string => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| format!("unbalanced parentheses in formula {raw:?}"))?;
            }
            _ => {}
        }
    }
    if string {
        return Err(format!("unclosed string literal in formula {raw:?}"));
    }
    if depth != 0 {
        return Err(format!("unbalanced parentheses in formula {raw:?}"));
    }
    Ok(formula)
}

fn parse_cell_value(
    raw: &Value,
    col_fmt: &str,
    highlight_inputs: bool,
    allow_errors: bool,
) -> Result<XlsxCell, String> {
    let formula_cell = |raw: &str, fmt, cached, inferred| {
        let formula = validate_xlsx_formula(raw, allow_errors)?;
        let style = if formula.contains('!') { 4 } else { 3 };
        Ok(XlsxCell::Formula(
            formula.into(),
            value_style(effective_format(fmt, inferred), style),
            cached,
        ))
    };
    Ok(match raw {
        Value::Null => XlsxCell::Blank,
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            let font = if highlight_inputs { 2 } else { 0 };
            let inferred = if f.fract() == 0.0 {
                NumberFormat::Integer
            } else {
                NumberFormat::Decimal
            };
            XlsxCell::Number(f, effective_format(col_fmt, inferred), font)
        }
        Value::Bool(b) => XlsxCell::Boolean(*b),
        Value::String(s) if col_fmt.trim().eq_ignore_ascii_case("text") => {
            XlsxCell::Text(s.clone(), 0)
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('=') && trimmed.len() > 1 {
                return formula_cell(trimmed, col_fmt, None, NumberFormat::General);
            }
            if !allow_errors {
                if let Some(error) = EXCEL_ERROR_LITERALS
                    .iter()
                    .find(|e| trimmed.eq_ignore_ascii_case(e))
                {
                    return Err(format!("cell contains Excel error literal {error}"));
                }
            }
            if let Some((n, inferred)) = financial_scalar(trimmed) {
                let fmt = effective_format(col_fmt, inferred);
                // An explicit display style must not relabel one unit as another.
                if has_financial_unit(inferred) && has_financial_unit(fmt) && inferred != fmt {
                    XlsxCell::Text(s.clone(), 0)
                } else {
                    let font = if highlight_inputs { 2 } else { 0 };
                    XlsxCell::Number(n, fmt, font)
                }
            } else {
                XlsxCell::Text(s.clone(), 0)
            }
        }
        Value::Object(obj) => {
            let fmt = obj.get("format").and_then(Value::as_str).unwrap_or(col_fmt);
            if let Some(f) = obj
                .get("formula")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty())
            {
                let (cached, cached_format) = if let Some(v) = obj.get("value") {
                    match parse_cell_value(v, fmt, false, allow_errors)? {
                        XlsxCell::Number(value, format, _) => {
                            (serde_json::Number::from_f64(value), format)
                        }
                        _ => (None, NumberFormat::General),
                    }
                } else {
                    (None, NumberFormat::General)
                };
                return formula_cell(f, fmt, cached, cached_format);
            }
            if let Some(v) = obj.get("value") {
                return parse_cell_value(v, fmt, highlight_inputs, allow_errors);
            }
            XlsxCell::Blank
        }
        other => XlsxCell::Text(other.to_string(), 0),
    })
}

const XLSX_MARKDOWN_MAX_BYTES: usize = 1 << 20;

pub(super) fn read_xlsx_markdown(path: &Path) -> Result<String, String> {
    let file =
        std::fs::File::open(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("XLSX Markdown input must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(XLSX_MARKDOWN_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    if bytes.len() > XLSX_MARKDOWN_MAX_BYTES {
        return Err("XLSX Markdown exceeds 1 MiB".into());
    }
    String::from_utf8(bytes).map_err(|_| "XLSX Markdown input must be UTF-8".into())
}

fn flush_xlsx_prose(section: &str, pending: &mut String, prose: &mut Vec<Value>) {
    let text = pending.trim();
    if !text.is_empty() {
        prose.push(json!([section, text]));
    }
    pending.clear();
}

fn markdown_tables_to_sheets(md: &str, title: &str) -> Vec<Value> {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

    let mut section = title.to_owned();
    let mut buffer = String::new();
    let mut prose = Vec::new();
    let mut sheets = Vec::new();
    let mut header = Vec::new();
    let mut row = Vec::new();
    let mut rows = Vec::new();
    let mut in_table = false;
    for event in Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Table(_)) => {
                flush_xlsx_prose(&section, &mut buffer, &mut prose);
                in_table = true;
            }
            Event::End(TagEnd::TableCell) => {
                // Type each cell once, in parse_cell_value. Eager float parsing
                // would lose leading zeros and misread locale-specific text.
                row.push(Value::String(buffer.trim().to_owned()));
                buffer.clear();
            }
            Event::End(TagEnd::TableHead) => header = std::mem::take(&mut row),
            Event::End(TagEnd::TableRow) => rows.push(std::mem::take(&mut row)),
            Event::End(TagEnd::Table) => {
                let name = if section.is_empty() {
                    format!("Table_{}", sheets.len() + 1)
                } else {
                    std::mem::take(&mut section)
                };
                sheets.push(json!({
                    "name": name,
                    "columns": std::mem::take(&mut header),
                    "rows": std::mem::take(&mut rows),
                }));
                in_table = false;
            }
            Event::Start(Tag::Heading { .. } | Tag::Item | Tag::CodeBlock(_)) if !in_table => {
                flush_xlsx_prose(&section, &mut buffer, &mut prose);
            }
            Event::End(TagEnd::Heading(_)) if !in_table => {
                let heading = buffer.trim();
                if !heading.is_empty() {
                    section = heading.to_owned();
                }
                buffer.clear();
            }
            Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::CodeBlock) if !in_table => {
                flush_xlsx_prose(&section, &mut buffer, &mut prose);
            }
            Event::Text(text) | Event::Code(text) => buffer.push_str(&text),
            Event::SoftBreak | Event::HardBreak => buffer.push(' '),
            _ => {}
        }
    }
    flush_xlsx_prose(&section, &mut buffer, &mut prose);
    if sheets.is_empty() && !prose.is_empty() {
        sheets.push(json!({
            "name": "Summary",
            "columns": [{"header":"Section", "width":24, "format":"text"}, {"header":"Content", "width":52, "format":"text"}],
            "rows": prose,
        }));
    }
    sheets
}

#[derive(Default)]
struct XlsxColumn {
    header: String,
    format: String,
    width: Option<f64>,
}

fn worksheet_columns(sheet: &Value) -> Vec<XlsxColumn> {
    if let Some(columns) = sheet.get("columns").and_then(Value::as_array) {
        return columns
            .iter()
            .map(|column| match column {
                Value::Object(spec) => XlsxColumn {
                    header: spec
                        .get("header")
                        .and_then(Value::as_str)
                        .or_else(|| spec.get("name").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_owned(),
                    format: spec
                        .get("format")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    width: spec
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|&w| w.is_finite() && w > 0.0),
                },
                other => XlsxColumn {
                    header: other
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| other.to_string()),
                    ..Default::default()
                },
            })
            .collect();
    }
    sheet
        .get("headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|header| XlsxColumn {
            header: header
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| header.to_string()),
            ..Default::default()
        })
        .collect()
}

fn spreadsheet_display_width(text: &str) -> f64 {
    text.chars()
        .map(|c| if c > '\u{2e80}' { 2.1 } else { 1.05 })
        .sum()
}

const XLSX_AUDIT_SHEET: &str = "Audit_Provenance";

fn audit_worksheet(
    prov: Option<&serde_json::Map<String, Value>>,
    title: &str,
    highlight_inputs: bool,
    host_owner_scope: Option<&str>,
) -> Result<Value, String> {
    fn text<'a>(prov: Option<&'a serde_json::Map<String, Value>>, key: &str) -> Option<&'a str> {
        prov?
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    }
    let clock = time::OffsetDateTime::now_utc();
    let generated = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        clock.year(),
        clock.month() as u8,
        clock.day(),
        clock.hour(),
        clock.minute(),
        clock.second()
    );
    let colors = if highlight_inputs || host_owner_scope.is_some() {
        "Blue = hardcoded inputs | Black = same-sheet formulas | Green = cross-sheet links"
    } else {
        "Black = same-sheet formulas | Green = cross-sheet links"
    };
    // Metadata is literal content. Only the host protocol can supply an
    // owner scope; never read it from workbook arguments or the environment.
    let fields = [
        ("Workbook Title", (!title.is_empty()).then_some(title)),
        ("Generated At", Some(generated.as_str())),
        (
            "Shipper / Tenant Scope",
            host_owner_scope.filter(|s| !s.is_empty()),
        ),
        ("Data Source", text(prov, "source")),
        (
            "As-Of / Period",
            text(prov, "as_of").or_else(|| text(prov, "period")),
        ),
        ("Owner / Client", text(prov, "owner_id")),
        ("Assumptions", text(prov, "assumptions")),
        ("Limitations & Gaps", text(prov, "limitations")),
        ("Color Convention", prov.is_some().then_some(colors)),
    ];
    let mut rows = Vec::new();
    for (label, value) in fields {
        if let Some(value) = value {
            if value.encode_utf16().take(32_768).count() > 32_767 {
                return Err(format!(
                    "audit field {label:?} exceeds Excel's cell text limit"
                ));
            }
            rows.push(json!([label, value]));
        }
    }
    Ok(json!({
        "name": XLSX_AUDIT_SHEET,
        "columns": [{"header": "Attribute", "width": 26}, {"header": "Detail", "width": 52}],
        "freeze_header": true,
        "rows": rows,
    }))
}

/// Compile a styled multi-sheet `.xlsx` workbook with live formulas and optional `Audit_Provenance`.
pub fn build_xlsx_bytes(
    params: &Value,
    workspace: Option<&Path>,
) -> Result<(Vec<u8>, usize, usize), String> {
    build_xlsx(params, workspace, None)
}

// Only the host contract can supply trusted tenant metadata. A normal Rust
// caller cannot set it through workbook arguments or ambient environment.
fn build_xlsx(
    params: &Value,
    workspace: Option<&Path>,
    host_owner_scope: Option<&str>,
) -> Result<(Vec<u8>, usize, usize), String> {
    let host = host_owner_scope.is_some();
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Workbook")
        .trim();
    let highlight_inputs = params
        .get("highlight_inputs")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allow_errors = params
        .get("allow_error_literals")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut sheets: Vec<Value> = params
        .get("sheets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let from_markdown = sheets.is_empty();
    if from_markdown {
        let md = if let Some(m) = params
            .get("markdown")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            m.to_owned()
        } else if let Some(mp) = params.get("markdown_path").and_then(Value::as_str) {
            let p = match workspace {
                Some(ws) => super::tools::resolve_read_path(ws, mp)?,
                None => Path::new(mp).to_path_buf(),
            };
            read_xlsx_markdown(&p)?
        } else {
            String::new()
        };
        if md.len() > XLSX_MARKDOWN_MAX_BYTES {
            return Err("XLSX Markdown exceeds 1 MiB".into());
        }
        if !md.trim().is_empty() {
            sheets = markdown_tables_to_sheets(&md, title);
        }
    }

    if sheets.is_empty() {
        return Err("export_xlsx requires `sheets` or Markdown containing tables or text".into());
    }

    let provenance = params.get("provenance").and_then(Value::as_object);
    let audit_index = if provenance.is_some() || host_owner_scope.is_some_and(|s| !s.is_empty()) {
        let index = sheets.len();
        sheets.push(audit_worksheet(
            provenance,
            title,
            highlight_inputs,
            host_owner_scope,
        )?);
        Some(index)
    } else {
        None
    };
    if host && sheets.len() > 64 {
        return Err("workbook exceeds 64-sheet limit".into());
    }
    let mut remaining_xml = 32 << 20;
    let mut used_names = HashSet::new();
    if audit_index.is_some() {
        // Reserve the real audit tab before resolving user-provided names.
        used_names.insert(XLSX_AUDIT_SHEET.to_ascii_lowercase());
    }
    let mut sheet_xmls: Vec<(String, String)> = Vec::with_capacity(sheets.len());
    let mut total_formulas = 0usize;

    for (s_idx, sheet) in sheets.iter().enumerate() {
        if host && !sheet.is_object() {
            return Err(format!("sheets[{s_idx}] must be an object"));
        }
        let raw_name = sheet.get("name").and_then(Value::as_str).unwrap_or("");
        let is_audit = audit_index == Some(s_idx);
        let name = if is_audit {
            XLSX_AUDIT_SHEET.to_owned()
        } else {
            sanitize_sheet_name(raw_name, s_idx, &mut used_names)
        };
        let columns = worksheet_columns(sheet);
        let rows_raw = sheet
            .get("rows")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let has_header = !columns.is_empty();
        let freeze = has_header
            && sheet
                .get("freeze_header")
                .and_then(Value::as_bool)
                .unwrap_or(true);
        let row_count = rows_raw.len() + usize::from(has_header);
        let col_count = columns
            .len()
            .max(
                rows_raw
                    .iter()
                    .filter_map(Value::as_array)
                    .map(Vec::len)
                    .max()
                    .unwrap_or(0),
            )
            .max(1);
        if col_count > 16_384 || row_count > 1_048_576 {
            return Err(format!(
                "sheet {name:?} exceeds Excel's row or column limit"
            ));
        }

        let mut widths = (0..col_count)
            .map(|idx| {
                columns.get(idx).and_then(|c| c.width).unwrap_or_else(|| {
                    columns.get(idx).map_or(11.0, |c| {
                        11.0f64.max(spreadsheet_display_width(&c.header) + 4.0)
                    })
                })
            })
            .collect::<Vec<_>>();
        let explicit_width = |idx: usize| columns.get(idx).is_some_and(|c| c.width.is_some());
        let mut rows_xml = String::new();
        let mut row_num = 1usize;
        if has_header {
            let _ = write!(rows_xml, r#"<row r="{row_num}" ht="24" customHeight="1">"#);
            for c_idx in 0..col_count {
                let h = columns
                    .get(c_idx)
                    .map(|c| c.header.as_str())
                    .unwrap_or_default();
                let r = format!("{}{row_num}", col_name(c_idx));
                let _ = write!(
                    rows_xml,
                    r#"<c r="{r}" s="1" t="inlineStr"><is><t>{}</t></is></c>"#,
                    xml_escape(h)
                );
            }
            rows_xml.push_str("</row>");
            row_num += 1;
        }

        for (row_idx, row) in rows_raw.iter().enumerate() {
            if host && !row.is_array() {
                return Err(format!("sheets[{s_idx}].rows[{row_idx}] must be an array"));
            }
            let cells = row.as_array().map(Vec::as_slice).unwrap_or_default();
            let summary = host && !is_audit && cells.first().is_some_and(is_summary_label);
            if summary {
                let _ = write!(rows_xml, r#"<row r="{row_num}" ht="21" customHeight="1">"#);
            } else {
                let _ = write!(rows_xml, r#"<row r="{row_num}">"#);
            }
            let style = |base, val| {
                if host {
                    host_style(base, val, summary, row_idx % 2 == 1)
                } else {
                    base
                }
            };
            for (c_idx, cell_val) in cells.iter().enumerate() {
                let col_fmt = columns
                    .get(c_idx)
                    .map(|c| c.format.as_str())
                    .unwrap_or_default();
                let r = format!("{}{row_num}", col_name(c_idx));
                if is_audit {
                    let style = if c_idx == 0 { AUDIT_LABEL_STYLE } else { 0 };
                    let text = cell_val.as_str().unwrap_or_default();
                    let _ = write!(
                        rows_xml,
                        r#"<c r="{r}" s="{style}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                        xml_escape(text)
                    );
                    continue;
                }
                match parse_cell_value(
                    cell_val,
                    col_fmt,
                    highlight_inputs && (!host || from_markdown || c_idx > 0),
                    allow_errors,
                )
                .map_err(|error| {
                    format!(
                        "sheet {name:?} row {} col {}: {error}",
                        row_idx + 1,
                        c_idx + 1
                    )
                })? {
                    XlsxCell::Blank => {
                        if host {
                            let st = style(0, cell_val);
                            let _ = write!(rows_xml, r#"<c r="{r}" s="{st}"/>"#);
                        }
                    }
                    XlsxCell::Number(n, fmt, font) => {
                        let st = style(value_style(fmt, font), cell_val);
                        let number = n.to_string();
                        let _ = write!(rows_xml, r#"<c r="{r}" s="{st}"><v>{number}</v></c>"#);
                        if !explicit_width(c_idx) {
                            widths[c_idx] =
                                widths[c_idx].max((number.len() as f64 + 5.0).min(28.0));
                        }
                    }
                    XlsxCell::Boolean(b) => {
                        let bit = u8::from(b);
                        if host {
                            let st = style(0, cell_val);
                            let _ =
                                write!(rows_xml, r#"<c r="{r}" s="{st}" t="b"><v>{bit}</v></c>"#);
                        } else {
                            let _ = write!(rows_xml, r#"<c r="{r}" t="b"><v>{bit}</v></c>"#);
                        }
                    }
                    XlsxCell::Text(t, st) => {
                        if host && t.encode_utf16().take(32_768).count() > 32_767 {
                            return Err(format!(
                                "sheet {name:?} row {} col {} exceeds Excel's cell text limit",
                                row_idx + 1,
                                c_idx + 1
                            ));
                        }
                        let base = if host {
                            host_text_style(cell_val, col_fmt, &t, st)
                        } else {
                            st
                        };
                        let st = style(base, cell_val);
                        rows_xml.push_str(&format!(
                            r#"<c r="{r}" s="{st}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                            xml_escape(&t)
                        ));
                        if !explicit_width(c_idx) && !t.is_empty() {
                            widths[c_idx] =
                                widths[c_idx].max((spreadsheet_display_width(&t) + 3.5).min(52.0));
                        }
                    }
                    XlsxCell::Formula(f, st, cached) => {
                        let st = if host && cell_val.is_string() && st < 5 {
                            style(value_style(NumberFormat::Decimal, st), cell_val)
                        } else {
                            style(st, cell_val)
                        };
                        total_formulas += 1;
                        if !explicit_width(c_idx) {
                            widths[c_idx] = widths[c_idx].max(13.0);
                        }
                        rows_xml
                            .push_str(&format!(r#"<c r="{r}" s="{st}"><f>{}</f>"#, xml_escape(&f)));
                        if let Some(value) = cached {
                            rows_xml.push_str(&format!("<v>{value}</v>"));
                        }
                        rows_xml.push_str("</c>");
                    }
                }
            }
            rows_xml.push_str("</row>");
            row_num += 1;
            if host && rows_xml.len() > remaining_xml {
                return Err("XLSX worksheet data exceeds the worker limit".into());
            }
        }
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0""#,
        );
        if s_idx == 0 {
            xml.push_str(r#" tabSelected="1""#);
        }
        xml.push('>');
        if freeze {
            xml.push_str(
                r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#,
            );
        }
        xml.push_str(r#"</sheetView></sheetViews><sheetFormatPr defaultRowHeight="18"/><cols>"#);
        for (idx, width) in widths.into_iter().enumerate() {
            let col = idx + 1;
            let width = width.clamp(10.0, 52.0);
            let _ = write!(
                xml,
                r#"<col min="{col}" max="{col}" width="{width:.2}" customWidth="1"/>"#
            );
        }
        xml.push_str("</cols><sheetData>");
        xml.push_str(&rows_xml);
        xml.push_str("</sheetData>");
        if has_header && row_count > 1 {
            let last = col_name(col_count - 1);
            let _ = write!(xml, r#"<autoFilter ref="A1:{last}{row_count}"/>"#);
        }
        xml.push_str("</worksheet>");
        if host {
            remaining_xml = remaining_xml
                .checked_sub(xml.len())
                .ok_or("XLSX worksheet data exceeds the worker limit")?;
        }
        sheet_xmls.push((name, xml));
    }

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    let mut wb_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><bookViews><workbookView activeTab="0"/></bookViews><sheets>"#,
    );
    let mut wb_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );

    let mut owned_entries: Vec<(String, Vec<u8>)> = Vec::new();
    for (i, (name, xml)) in sheet_xmls.iter().enumerate() {
        let sid = i + 1;
        content_types.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{sid}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        wb_xml.push_str(&format!(
            r#"<sheet name="{}" sheetId="{sid}" r:id="rId{sid}"/>"#,
            xml_escape(name)
        ));
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{sid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{sid}.xml"/>"#
        ));
        owned_entries.push((
            format!("xl/worksheets/sheet{sid}.xml"),
            xml.as_bytes().to_vec(),
        ));
    }
    let style_rid = sheet_xmls.len() + 1;
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{style_rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#
    ));
    content_types.push_str("</Types>");
    wb_xml.push_str(r#"</sheets><calcPr calcId="191029" fullCalcOnLoad="1"/></workbook>"#);
    wb_rels.push_str("</Relationships>");

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;

    owned_entries.push(("[Content_Types].xml".into(), content_types.into_bytes()));
    owned_entries.push(("_rels/.rels".into(), root_rels.as_bytes().to_vec()));
    owned_entries.push(("xl/workbook.xml".into(), wb_xml.into_bytes()));
    owned_entries.push(("xl/_rels/workbook.xml.rels".into(), wb_rels.into_bytes()));
    owned_entries.push(("xl/styles.xml".into(), xlsx_styles_xml(host).into_bytes()));

    let refs: Vec<(&str, Vec<u8>)> = owned_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let bytes = write_zip_entries(&refs)?;
    Ok((bytes, sheet_xmls.len(), total_formulas))
}

fn host_text_style(raw: &Value, col_fmt: &str, text: &str, base: u32) -> u32 {
    let fmt = raw.get("format").and_then(Value::as_str).unwrap_or(col_fmt);
    let iso_date = text.len() == 10
        && text.bytes().enumerate().all(|(idx, byte)| {
            if idx == 4 || idx == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        });
    if (fmt.trim().is_empty() && iso_date)
        || effective_format(fmt, NumberFormat::General) == NumberFormat::Date
    {
        value_style(NumberFormat::Date, 0)
    } else {
        base
    }
}

fn is_summary_label(cell: &Value) -> bool {
    let label = cell
        .as_str()
        .or_else(|| cell.get("value").and_then(Value::as_str));
    label.is_some_and(|s| {
        let lower = s.trim().to_lowercase();
        [
            "total",
            "subtotal",
            "net ",
            "ebitda",
            "free cash flow",
            "合计",
            "总计",
            "小计",
            "净额",
        ]
        .iter()
        .any(|keyword| lower.starts_with(keyword) || lower == keyword.trim())
    })
}

// The subprocess protocol carries approved data only. No request field can
// name a source or destination file. Stdout is one JSON metadata line + ZIP.
pub fn run_host_xlsx(mut input: impl Read, mut output: impl Write) -> Result<(), String> {
    const LIMIT: usize = 4 << 20;
    let mut body = Vec::new();
    input
        .by_ref()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() > LIMIT {
        return Err("XLSX request exceeds 4 MiB".into());
    }
    let request: Value =
        serde_json::from_slice(&body).map_err(|_| "invalid XLSX worker request")?;
    let owner_scope = request
        .get("owner_scope")
        .and_then(Value::as_str)
        .ok_or("invalid XLSX worker owner scope")?;
    let workbook = request
        .get("workbook")
        .filter(|v| v.is_object())
        .ok_or("invalid XLSX worker workbook")?;
    if workbook.get("markdown_path").is_some() {
        return Err("XLSX worker accepts workbook data, not paths".into());
    }
    let (data, sheet_count, formula_count) = build_xlsx(workbook, None, Some(owner_scope))?;
    if data.len() > LIMIT {
        return Err("XLSX output exceeds 4 MiB".into());
    }
    writeln!(
        output,
        "{}",
        json!({
            "bytes": data.len(), "sheet_count": sheet_count, "formula_count": formula_count
        })
    )
    .map_err(|e| e.to_string())?;
    output.write_all(&data).map_err(|e| e.to_string())
}

/// Compile Markdown into an executive `.docx` archive.
pub fn build_docx_bytes(params: &Value, workspace: Option<&Path>) -> Result<Vec<u8>, String> {
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let subtitle = params
        .get("subtitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let md = if let Some(m) = params.get("markdown").and_then(Value::as_str) {
        m.to_owned()
    } else if let Some(mp) = params.get("markdown_path").and_then(Value::as_str) {
        let p = match workspace {
            Some(ws) => super::tools::resolve_read_path(ws, mp)?,
            None => Path::new(mp).to_path_buf(),
        };
        std::fs::read_to_string(&p).map_err(|e| format!("Failed to read `{mp}`: {e}"))?
    } else {
        return Err("export_docx requires `markdown` or `markdown_path`".into());
    };

    let mut body = String::new();
    if !title.is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
            xml_escape(title)
        ));
    }
    if !subtitle.is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:r><w:rPr><w:color w:val="475569"/></w:rPr><w:t>{}</w:t></w:r></w:p>"#,
            xml_escape(subtitle)
        ));
    }

    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("### ") {
            body.push_str(&format!(
                r#"<w:p><w:pPr><w:pStyle w:val="Heading3"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
                xml_escape(rest.trim())
            ));
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            body.push_str(&format!(
                r#"<w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
                xml_escape(rest.trim())
            ));
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            body.push_str(&format!(
                r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
                xml_escape(rest.trim())
            ));
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            body.push_str(&format!(
                r#"<w:p><w:r><w:t>• {}</w:t></w:r></w:p>"#,
                xml_escape(rest.trim())
            ));
        } else {
            body.push_str(&format!(
                r#"<w:p><w:r><w:t>{}</w:t></w:r></w:p>"#,
                xml_escape(trimmed)
            ));
        }
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:rPr><w:b/><w:sz w:val="32"/><w:color w:val="1B365D"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:rPr><w:b/><w:sz w:val="26"/><w:color w:val="1E293B"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:rPr><w:b/><w:sz w:val="22"/></w:rPr></w:style></w:styles>"#;
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

    write_zip_entries(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document_xml.into_bytes()),
        ("word/styles.xml", styles_xml.as_bytes().to_vec()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
    ])
}

/// Compile Markdown into a 16:9 widescreen `.pptx` archive (each heading starts a slide).
pub fn build_pptx_bytes(
    params: &Value,
    workspace: Option<&Path>,
) -> Result<(Vec<u8>, usize), String> {
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let subtitle = params
        .get("subtitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let md = if let Some(m) = params.get("markdown").and_then(Value::as_str) {
        m.to_owned()
    } else if let Some(mp) = params.get("markdown_path").and_then(Value::as_str) {
        let p = match workspace {
            Some(ws) => super::tools::resolve_read_path(ws, mp)?,
            None => Path::new(mp).to_path_buf(),
        };
        std::fs::read_to_string(&p).map_err(|e| format!("Failed to read `{mp}`: {e}"))?
    } else {
        return Err("export_pptx requires `markdown` or `markdown_path`".into());
    };

    let mut slides: Vec<(String, Vec<String>)> = Vec::new();
    if !title.is_empty() {
        let sub = if subtitle.is_empty() {
            Vec::new()
        } else {
            vec![subtitle.to_owned()]
        };
        slides.push((title.to_owned(), sub));
    }

    let mut cur_title = String::new();
    let mut cur_lines: Vec<String> = Vec::new();
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(h) = trimmed.strip_prefix('#') {
            if !cur_title.is_empty() || !cur_lines.is_empty() {
                slides.push((
                    if cur_title.is_empty() {
                        "Slide".to_owned()
                    } else {
                        cur_title.clone()
                    },
                    cur_lines.clone(),
                ));
                cur_lines.clear();
            }
            cur_title = h.trim_start_matches('#').trim().to_owned();
        } else {
            let clean = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .unwrap_or(trimmed)
                .trim();
            cur_lines.push(clean.to_owned());
        }
    }
    if !cur_title.is_empty() || !cur_lines.is_empty() {
        slides.push((
            if cur_title.is_empty() {
                "Slide".to_owned()
            } else {
                cur_title
            },
            cur_lines,
        ));
    }
    if slides.is_empty() {
        return Err("export_pptx produced zero slides".into());
    }

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>"#,
    );
    let mut pres_sld_list = String::new();
    let mut pres_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>"#,
    );

    let mut owned_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let slide_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#;

    for (idx, (stitle, body_lines)) in slides.iter().enumerate() {
        let num = idx + 1;
        let rid = idx + 2;
        let sid = 256 + idx;
        content_types.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{num}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
        pres_sld_list.push_str(&format!(r#"<p:sldId id="{sid}" r:id="rId{rid}"/>"#));
        pres_rels.push_str(&format!(
            r#"<Relationship Id="rId{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{num}.xml"/>"#
        ));
        let mut body_paras = String::new();
        for b in body_lines {
            body_paras.push_str(&format!(
                r#"<a:p><a:r><a:rPr lang="en-US" sz="1800"/><a:t>• {}</a:t></a:r></a:p>"#,
                xml_escape(b)
            ));
        }
        if body_paras.is_empty() {
            body_paras.push_str("<a:p><a:endParaRPr/></a:p>");
        }
        let slide_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="11277600" cy="900000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="2800" b="1"/><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="1350000"/><a:ext cx="11277600" cy="5000000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr wrap="square"/><a:lstStyle/>{body_paras}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
            xml_escape(stitle)
        );
        owned_entries.push((format!("ppt/slides/slide{num}.xml"), slide_xml.into_bytes()));
        owned_entries.push((
            format!("ppt/slides/_rels/slide{num}.xml.rels"),
            slide_rels.as_bytes().to_vec(),
        ));
    }

    content_types.push_str("</Types>");
    pres_rels.push_str("</Relationships>");
    let pres_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>{pres_sld_list}</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#;
    let layout_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank"><p:cSld name="Blank"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>"#;
    let layout_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#;
    let master_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"#;
    let master_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#;

    owned_entries.push(("[Content_Types].xml".into(), content_types.into_bytes()));
    owned_entries.push(("_rels/.rels".into(), root_rels.as_bytes().to_vec()));
    owned_entries.push(("ppt/presentation.xml".into(), pres_xml.into_bytes()));
    owned_entries.push((
        "ppt/_rels/presentation.xml.rels".into(),
        pres_rels.into_bytes(),
    ));
    owned_entries.push((
        "ppt/slideLayouts/slideLayout1.xml".into(),
        layout_xml.as_bytes().to_vec(),
    ));
    owned_entries.push((
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
        layout_rels.as_bytes().to_vec(),
    ));
    owned_entries.push((
        "ppt/slideMasters/slideMaster1.xml".into(),
        master_xml.as_bytes().to_vec(),
    ));
    owned_entries.push((
        "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
        master_rels.as_bytes().to_vec(),
    ));

    let refs: Vec<(&str, Vec<u8>)> = owned_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let bytes = write_zip_entries(&refs)?;
    Ok((bytes, slides.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::office_read::extract_office_text;

    fn workbook_member(bytes: &[u8], name: &str) -> String {
        use std::io::Read as _;
        let zip = rawzip::ZipArchive::from_slice(bytes).unwrap();
        let item = zip
            .entries()
            .map(Result::unwrap)
            .find(|e| e.file_path().as_ref() == name.as_bytes())
            .unwrap();
        let entry = zip.get_entry(item.wayfinder()).unwrap();
        let mut text = String::new();
        entry
            .verifying_reader(flate2::bufread::DeflateDecoder::new(entry.data()))
            .read_to_string(&mut text)
            .unwrap();
        text
    }

    fn inline_rows(xml: &str) -> Vec<Vec<String>> {
        let sheet = roxmltree::Document::parse(xml).unwrap();
        sheet
            .descendants()
            .filter(|n| n.has_tag_name("row"))
            .map(|r| {
                r.children()
                    .filter(|n| n.has_tag_name("c"))
                    .map(|c| {
                        assert_eq!(c.attribute("t"), Some("inlineStr"));
                        assert!(!c.children().any(|n| n.has_tag_name("f")));
                        c.descendants()
                            .find(|n| n.has_tag_name("t"))
                            .and_then(|n| n.text())
                            .unwrap_or_default()
                            .to_owned()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn audit_provenance_matches_go_metadata_and_layout_through_the_export_tool() {
        let workspace = tempfile::tempdir().unwrap();
        let mut args: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/xlsx_audit_provenance.json"
        ))
        .unwrap();
        args["path"] = json!("review.xlsx");

        let export =
            super::super::tools::execute_tool(workspace.path(), "export_xlsx", &args, true);
        assert_eq!(export["ok"], true, "{export}");
        let bytes = std::fs::read(workspace.path().join("review.xlsx")).unwrap();
        let audit = workbook_member(&bytes, "xl/worksheets/sheet2.xml");
        let rows = inline_rows(&audit);
        let expected = [
            ("Attribute", "Detail"),
            ("Workbook Title", "Synthetic due-diligence review"),
            ("Generated At", ""),
            ("Data Source", "Public filing fixtures & sample ledger"),
            ("As-Of / Period", "2026-09-30"),
            ("Owner / Client", "Synthetic Research Desk"),
            ("Assumptions", "Reported figures only"),
            (
                "Limitations & Gaps",
                "No verification beyond the supplied sample",
            ),
            (
                "Color Convention",
                "Blue = hardcoded inputs | Black = same-sheet formulas | Green = cross-sheet links",
            ),
        ];
        assert_eq!(rows.len(), expected.len());
        let timestamp = regex::Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC$").unwrap();
        for (actual, (key, value)) in rows.iter().zip(expected) {
            assert_eq!(actual.len(), 2);
            assert_eq!(actual[0], key);
            if key == "Generated At" {
                assert!(timestamp.is_match(&actual[1]));
            } else {
                assert_eq!(actual[1], value);
            }
        }
        let doc = roxmltree::Document::parse(&audit).unwrap();
        assert_eq!(
            doc.descendants()
                .filter(|n| n.has_tag_name("col"))
                .map(|n| n.attribute("width").unwrap())
                .collect::<Vec<_>>(),
            ["26.00", "52.00"]
        );
        assert!(doc
            .descendants()
            .any(|n| n.has_tag_name("pane") && n.attribute("topLeftCell") == Some("A2")));
        let workbook = workbook_member(&bytes, "xl/workbook.xml");
        assert!(workbook.contains(r#"name="Audit_Provenance" sheetId="2""#));
        let regular_sheet = workbook_member(&bytes, "xl/worksheets/sheet1.xml");
        assert!(regular_sheet.contains("<f>B2*2</f>"));
    }

    #[test]
    fn audit_tab_is_opt_in_canonical_and_formula_free() {
        let mut args = json!({
            "title": "=SUM(1,2)",
            "highlight_inputs": false,
            "owner_scope": "not an export field",
            "sheets": [{"name": "aUdit_Provenance", "columns": ["Label"], "rows": [["Caller sheet"]]}],
        });
        assert_eq!(build_xlsx_bytes(&args, None).unwrap().1, 1);

        args["provenance"] = json!({
            "source": "=SUM(3,4)",
            "as_of": "2026-09-30",
            "period": "Do not use this fallback",
            "owner_id": "00032",
            "assumptions": "  ",
            "limitations": ["not a string"],
            "token": "hidden test marker",
        });
        let (bytes, sheets, formulas) = build_xlsx_bytes(&args, None).unwrap();
        assert_eq!((sheets, formulas), (2, 0));
        let wb = workbook_member(&bytes, "xl/workbook.xml");
        assert!(wb.contains(r#"name="aUdit_Provenance_2" sheetId="1""#));
        assert!(wb.contains(r#"name="Audit_Provenance" sheetId="2""#));
        let rows = inline_rows(&workbook_member(&bytes, "xl/worksheets/sheet2.xml"));
        assert!(rows.iter().any(|r| r == &["Workbook Title", "=SUM(1,2)"]));
        assert!(rows.iter().any(|r| r == &["Data Source", "=SUM(3,4)"]));
        assert!(rows.iter().any(|r| r == &["As-Of / Period", "2026-09-30"]));
        assert!(rows.iter().any(|r| r == &["Owner / Client", "00032"]));
        assert!(!rows.iter().flatten().any(|v| v.contains("Blue =")
            || v.contains("not an export field")
            || v.contains("hidden test marker")
            || v.contains("Do not use")
            || v.contains("not a string")));

        args["provenance"]["source"] = json!("a".repeat(32_768));
        assert!(build_xlsx_bytes(&args, None)
            .unwrap_err()
            .contains("cell text limit"));
    }

    #[test]
    fn xlsx_layout_matches_the_go_fixture_through_the_export_tool() {
        let workspace = tempfile::tempdir().unwrap();
        let mut args: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/xlsx_layout.json")).unwrap();
        args["path"] = json!("layout.xlsx");
        let result =
            super::super::tools::execute_tool(workspace.path(), "export_xlsx", &args, true);
        assert_eq!(result["ok"], true, "{result}");
        let bytes = std::fs::read(workspace.path().join("layout.xlsx")).unwrap();

        // Capture of the same JSON fixture via the Go exporter, comparing
        // worksheet semantics rather than ZIP bytes or shared-string storage.
        for (idx, (widths, frozen, filter, label, selected)) in [
            (
                &["10.00", "30.00", "52.00", "13.00"][..],
                false,
                Some("A1:D3"),
                Some("经营现金流"),
                true,
            ),
            (
                &["18.70", "11.00"][..],
                true,
                None,
                Some("盘点与审核记录"),
                false,
            ),
            (&["18.20", "11.00", "20.00"][..], false, None, None, false),
        ]
        .into_iter()
        .enumerate()
        {
            let sheet_xml = workbook_member(&bytes, &format!("xl/worksheets/sheet{}.xml", idx + 1));
            let sheet = roxmltree::Document::parse(&sheet_xml).unwrap();
            let get = |tag: &str| sheet.descendants().find(|node| node.has_tag_name(tag));
            let pane = get("pane");
            assert_eq!(pane.is_some(), frozen, "sheet {}", idx + 1);
            if let Some(pane) = pane {
                assert_eq!(pane.attribute("topLeftCell"), Some("A2"));
                assert_eq!(pane.attribute("ySplit"), Some("1"));
                assert_eq!(pane.attribute("state"), Some("frozen"));
            }
            assert_eq!(
                get("sheetView").unwrap().attribute("tabSelected"),
                selected.then_some("1")
            );
            assert_eq!(get("autoFilter").and_then(|n| n.attribute("ref")), filter);
            let actual: Vec<_> = get("cols")
                .unwrap()
                .children()
                .filter(|n| n.has_tag_name("col"))
                .map(|c| c.attribute("width").unwrap())
                .collect();
            assert_eq!(actual, widths);
            let base_tags = sheet
                .root_element()
                .children()
                .filter(|n| n.is_element())
                .map(|n| n.tag_name().name())
                .collect::<Vec<_>>();
            assert_eq!(
                &base_tags[..4],
                &["sheetViews", "sheetFormatPr", "cols", "sheetData"]
            );
            let first_row = get("row").unwrap();
            assert_eq!(first_row.attribute("ht"), label.map(|_| "24"));
            if let Some(label) = label {
                assert!(first_row
                    .descendants()
                    .any(|n| n.is_text() && n.text() == Some(label)));
            }
        }
        let workbook_xml = workbook_member(&bytes, "xl/workbook.xml");
        let workbook = roxmltree::Document::parse(&workbook_xml).unwrap();
        assert!(workbook
            .descendants()
            .any(|n| n.has_tag_name("workbookView") && n.attribute("activeTab") == Some("0")));
    }

    #[test]
    fn rejects_width_outside_the_xlsx_grid_instead_of_creating_invalid_refs() {
        let row = vec![Value::Null; 16_385];
        let args = json!({"sheets": [{"name": "Too wide", "columns": ["a"], "rows": [row]}]});
        assert!(build_xlsx_bytes(&args, None)
            .unwrap_err()
            .contains("row or column limit"));
    }

    #[test]
    fn packaged_export_writes_financial_values_as_typed_ooxml_cells() {
        let work = tempfile::tempdir().unwrap();
        let mut args: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/xlsx_financial_cells.json"
        ))
        .unwrap();
        args["path"] = json!("review.xlsx");
        let target = work.path().join("review.xlsx");
        let denied = super::super::tools::execute_tool(work.path(), "export_xlsx", &args, false);
        assert_eq!(denied["ok"], false);
        assert!(!target.exists());
        let export = super::super::tools::execute_tool(work.path(), "export_xlsx", &args, true);
        assert_eq!(export["ok"], true, "{export}");
        let bytes = std::fs::read(target).unwrap();
        let sheet_xml = workbook_member(&bytes, "xl/worksheets/sheet1.xml");
        let styles_xml = workbook_member(&bytes, "xl/styles.xml");
        let sheet = roxmltree::Document::parse(&sheet_xml).unwrap();
        let styles = roxmltree::Document::parse(&styles_xml).unwrap();
        let xfs = styles
            .root_element()
            .children()
            .find(|n| n.has_tag_name("cellXfs"))
            .unwrap();
        let number_formats = styles
            .root_element()
            .children()
            .find(|n| n.has_tag_name("numFmts"))
            .unwrap();

        let cell = |r: &str| {
            sheet
                .descendants()
                .find(|n| n.has_tag_name("c") && n.attribute("r") == Some(r))
                .unwrap()
        };
        let text = |cell: roxmltree::Node<'_, '_>| {
            cell.descendants()
                .find(|n| n.has_tag_name("t"))
                .and_then(|t| t.text())
                .map(str::to_owned)
        };
        let value = |r: &str| {
            cell(r)
                .children()
                .find(|n| n.has_tag_name("v"))
                .and_then(|v| v.text())
                .unwrap()
        };
        let format = |r: &str| {
            let idx: usize = cell(r).attribute("s").unwrap().parse().unwrap();
            let xf = xfs
                .children()
                .filter(|n| n.has_tag_name("xf"))
                .nth(idx)
                .unwrap();
            let id = xf.attribute("numFmtId").unwrap();
            number_formats
                .children()
                .find(|n| n.attribute("numFmtId") == Some(id))
                .and_then(|n| n.attribute("formatCode"))
                .unwrap()
                .to_owned()
        };
        for (r, expected, format_prefix) in [
            ("B2", 0.095, "0.00%"),
            ("B3", 1200.0, "$#,##0.00"),
            ("B4", -250.0, "\"¥\""),
            ("B5", 1200.0, "#,##0;"),
            ("B6", 7.5, "0.0\"x\""),
            ("B9", 1095.89, "$#,##0.00"),
        ] {
            assert!(cell(r).attribute("t").is_none(), "{r}");
            assert_eq!(value(r).parse::<f64>().unwrap(), expected);
            assert!(format(r).starts_with(format_prefix), "{r}: {}", format(r));
        }
        assert_eq!(text(cell("B7")).as_deref(), Some("002594"));
        assert_eq!(cell("B8").attribute("t"), Some("b"));
        assert_eq!(value("B8"), "1");
        assert_eq!(
            cell("B9")
                .children()
                .find(|n| n.has_tag_name("f"))
                .unwrap()
                .text(),
            Some("B3/(1+B2)")
        );
        assert_eq!(text(cell("B10")).as_deref(), Some("2026-12-09"));
    }

    #[test]
    fn preserves_ambiguous_and_explicit_text_instead_of_guessing() {
        for (input, fmt) in [
            ("1,20", ""),
            ("€1.200,00", ""),
            ("001234", ""),
            ("2026-12-09", ""),
            ("9.5%", "text"),
            ("10.5", "text"),
            ("€20", "USD"),
            ("9.5%", "USD"),
            ("($-10)", ""),
        ] {
            assert!(
                matches!(parse_cell_value(&json!(input), fmt, true, false).unwrap(),
                XlsxCell::Text(s, _) if s == input),
                "{input} / {fmt}"
            );
        }
        assert!(matches!(
            parse_cell_value(&json!("€20"), "currency", false, false).unwrap(),
            XlsxCell::Number(20.0, NumberFormat::Eur, 0)
        ));
        assert!(matches!(
            parse_cell_value(&json!(0.095), "percentage", false, false).unwrap(),
            XlsxCell::Number(0.095, NumberFormat::Percent, 0)
        ));
        let XlsxCell::Formula(_, style, _) = parse_cell_value(
            &json!({"formula": "=Assumptions!B2", "value": "$1,200.00"}),
            "",
            true,
            false,
        )
        .unwrap() else {
            panic!("expected a cross-sheet formula")
        };
        assert_eq!(style, value_style(NumberFormat::Usd, 4));
    }

    #[test]
    fn spreadsheet_formula_validation_keeps_the_go_contract() {
        assert_eq!(
            validate_xlsx_formula(r#"=IF(A1=1,"a""(b)","")"#, false).unwrap(),
            r#"IF(A1=1,"a""(b)","")"#
        );
        assert!(validate_xlsx_formula("=A1+#ref!", false)
            .unwrap_err()
            .contains("#REF!"));
        assert_eq!(
            validate_xlsx_formula("=A1+#REF!", true).unwrap(),
            "A1+#REF!"
        );
        assert!(validate_xlsx_formula("=SUM(1", false)
            .unwrap_err()
            .contains("unbalanced parentheses"));
        assert!(validate_xlsx_formula(r#"=LOWER("unterminated)"#, false)
            .unwrap_err()
            .contains("unclosed string"));
    }

    #[test]
    fn round_trips_xlsx_docx_and_pptx_through_office_read() {
        let (xlsx, sheet_cnt, formula_cnt) = build_xlsx_bytes(
            &json!({
                "title": "Model",
                "sheets": [{
                    "name": "P&L",
                    "columns": [{"header": "Metric"}, {"header": "Value", "format": "currency"}],
                    "rows": [["Revenue", 1000], ["Double", "=B2*2"]]
                }],
                "provenance": {"source": "unit-test"}
            }),
            None,
        )
        .unwrap();
        assert_eq!(sheet_cnt, 2);
        assert_eq!(formula_cnt, 1);
        let xlsx_txt = extract_office_text(&xlsx, "xlsx").unwrap();
        assert!(xlsx_txt.contains("Revenue"));
        assert!(xlsx_txt.contains("=B2*2"));
        assert!(xlsx_txt.contains("Audit_Provenance"));

        let docx = build_docx_bytes(
            &json!({"title": "Exec Memo", "markdown": "## Summary\n- Shipped v1\nDone."}),
            None,
        )
        .unwrap();
        let docx_txt = extract_office_text(&docx, "docx").unwrap();
        assert!(docx_txt.contains("Exec Memo"));
        assert!(docx_txt.contains("Shipped v1"));

        let (pptx, slide_cnt) = build_pptx_bytes(
            &json!({"title": "Q4 Deck", "markdown": "# Agenda\n- Item A\n# Next\n- Item B"}),
            None,
        )
        .unwrap();
        assert_eq!(slide_cnt, 3);
        let pptx_txt = extract_office_text(&pptx, "pptx").unwrap();
        assert!(pptx_txt.contains("Q4 Deck"));
        assert!(pptx_txt.contains("Item B"));
    }
}
