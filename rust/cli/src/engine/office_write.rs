//! Zero-dependency OOXML generator (`export_xlsx`, `export_docx`, `export_pptx`),
//! migrated from Go `xlsx_write.go` & `office_deliverables.go`.
//!
//! Uses `flate2::write::DeflateEncoder` + `flate2::Crc` (already in `aria-native`)
//! to emit valid standard ZIP/OOXML archives without adding external crates.

use flate2::{write::DeflateEncoder, Compression, Crc};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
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
    Number(f64, u32),
    Text(String, u32),
    Formula(String, u32, Option<serde_json::Number>),
}

// Style indices in styles.xml:
// 0 = default text, 1 = bold header (dark slate fill, white text), 2 = blue numeric input,
// 3 = black formula, 4 = green cross-sheet formula, 5 = currency (#,##0.00), 6 = percent (0.00%)
fn xlsx_styles_xml() -> &'static str {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r#"<numFmts count="2">"#,
        r#"<numFmt numFmtId="164" formatCode="$#,##0.00;($#,##0.00);&quot;-&quot;"/>"#,
        r#"<numFmt numFmtId="165" formatCode="0.00%"/>"#,
        r#"</numFmts>"#,
        r#"<fonts count="5">"#,
        r#"<font><sz val="11"/><color rgb="FF0F172A"/><name val="Calibri"/></font>"#,
        r#"<font><b/><sz val="11"/><color rgb="FFFFFFFF"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF0000FF"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF000000"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color rgb="FF008000"/><name val="Calibri"/></font>"#,
        r#"</fonts>"#,
        r#"<fills count="3">"#,
        r#"<fill><patternFill patternType="none"/></fill>"#,
        r#"<fill><patternFill patternType="gray125"/></fill>"#,
        r#"<fill><patternFill patternType="solid"><fgColor rgb="FF1E293B"/></patternFill></fill>"#,
        r#"</fills>"#,
        r#"<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"#,
        r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
        r#"<cellXfs count="7">"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#,
        r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="0" xfId="0" applyFont="1" applyFill="1"/>"#,
        r#"<xf numFmtId="0" fontId="2" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
        r#"<xf numFmtId="0" fontId="3" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
        r#"<xf numFmtId="0" fontId="4" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
        r#"<xf numFmtId="164" fontId="2" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>"#,
        r#"<xf numFmtId="165" fontId="2" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>"#,
        r#"</cellXfs>"#,
        r#"</styleSheet>"#,
    )
}

fn style_for_format(fmt: &str, default_style: u32) -> u32 {
    match fmt.trim().to_ascii_lowercase().as_str() {
        "currency" | "usd" | "money" => 5,
        "percent" | "pct" | "%" => 6,
        _ => default_style,
    }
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
    let formula_cell = |raw: &str, cached| {
        let formula = validate_xlsx_formula(raw, allow_errors)?;
        let style = if formula.contains('!') { 4 } else { 3 };
        Ok(XlsxCell::Formula(formula.into(), style, cached))
    };
    Ok(match raw {
        Value::Null => XlsxCell::Blank,
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            let base = if highlight_inputs { 2 } else { 0 };
            XlsxCell::Number(f, style_for_format(col_fmt, base))
        }
        Value::Bool(b) => XlsxCell::Text(if *b { "TRUE" } else { "FALSE" }.to_owned(), 0),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('=') && trimmed.len() > 1 {
                return formula_cell(trimmed, None);
            }
            if !allow_errors {
                if let Some(error) = EXCEL_ERROR_LITERALS
                    .iter()
                    .find(|e| trimmed.eq_ignore_ascii_case(e))
                {
                    return Err(format!("cell contains Excel error literal {error}"));
                }
            }
            XlsxCell::Text(s.clone(), 0)
        }
        Value::Object(obj) => {
            let fmt = obj.get("format").and_then(Value::as_str).unwrap_or(col_fmt);
            if let Some(f) = obj
                .get("formula")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty())
            {
                let cached = if let Some(v) = obj.get("value") {
                    match parse_cell_value(v, fmt, false, allow_errors)? {
                        XlsxCell::Number(value, _) => serde_json::Number::from_f64(value),
                        _ => None,
                    }
                } else {
                    None
                };
                return formula_cell(f, cached);
            }
            if let Some(v) = obj.get("value") {
                return parse_cell_value(v, fmt, highlight_inputs, allow_errors);
            }
            XlsxCell::Blank
        }
        other => XlsxCell::Text(other.to_string(), 0),
    })
}

fn markdown_tables_to_sheets(md: &str, default_title: &str) -> Vec<Value> {
    let mut sheets = Vec::new();
    let mut current_title = if default_title.is_empty() {
        "Data".to_owned()
    } else {
        default_title.to_owned()
    };
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut in_table = false;

    let flush =
        |title: &str, hdrs: &mut Vec<String>, rws: &mut Vec<Vec<Value>>, out: &mut Vec<Value>| {
            if !hdrs.is_empty() {
                out.push(json!({
                    "name": title,
                    "columns": hdrs.clone(),
                    "rows": rws.clone(),
                }));
                hdrs.clear();
                rws.clear();
            }
        };

    for line in md.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed.strip_prefix('#') {
            flush(&current_title, &mut headers, &mut rows, &mut sheets);
            in_table = false;
            let clean = h.trim_start_matches('#').trim();
            if !clean.is_empty() {
                current_title = clean.to_owned();
            }
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let cells: Vec<String> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_owned())
                .collect();
            if cells
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'))
            {
                continue;
            }
            if !in_table {
                headers = cells;
                in_table = true;
            } else {
                let row_vals: Vec<Value> = cells
                    .into_iter()
                    .map(|c| {
                        if c.starts_with('=') {
                            Value::String(c)
                        } else if let Ok(n) = c.replace(',', "").parse::<f64>() {
                            if n.is_finite() {
                                json!(n)
                            } else {
                                Value::String(c)
                            }
                        } else {
                            Value::String(c)
                        }
                    })
                    .collect();
                rows.push(row_vals);
            }
        } else if in_table {
            flush(&current_title, &mut headers, &mut rows, &mut sheets);
            in_table = false;
        }
    }
    flush(&current_title, &mut headers, &mut rows, &mut sheets);
    sheets
}

/// Compile a styled multi-sheet `.xlsx` workbook with live formulas and optional `Audit_Provenance`.
pub fn build_xlsx_bytes(
    params: &Value,
    workspace: Option<&Path>,
) -> Result<(Vec<u8>, usize, usize), String> {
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

    if sheets.is_empty() {
        let md = if let Some(m) = params.get("markdown").and_then(Value::as_str) {
            m.to_owned()
        } else if let Some(mp) = params.get("markdown_path").and_then(Value::as_str) {
            let p = match workspace {
                Some(ws) => super::tools::resolve_read_path(ws, mp)?,
                None => Path::new(mp).to_path_buf(),
            };
            std::fs::read_to_string(&p).map_err(|e| format!("Failed to read `{mp}`: {e}"))?
        } else {
            String::new()
        };
        if !md.trim().is_empty() {
            sheets = markdown_tables_to_sheets(&md, title);
        }
    }

    if sheets.is_empty() {
        return Err(
            "export_xlsx requires `sheets`, `markdown`, or `markdown_path` with tables".into(),
        );
    }

    if let Some(prov) = params.get("provenance").and_then(Value::as_object) {
        let prov_rows: Vec<Value> = prov
            .iter()
            .map(|(k, v)| json!([k, v.to_string().trim_matches('"')]))
            .collect();
        sheets.push(json!({
            "name": "Audit_Provenance",
            "columns": ["Field", "Value"],
            "rows": prov_rows,
        }));
    }

    let mut used_names = HashSet::new();
    let mut sheet_xmls: Vec<(String, String)> = Vec::with_capacity(sheets.len());
    let mut total_formulas = 0usize;

    for (s_idx, sheet) in sheets.iter().enumerate() {
        let raw_name = sheet.get("name").and_then(Value::as_str).unwrap_or("");
        let name = sanitize_sheet_name(raw_name, s_idx, &mut used_names);
        let cols_raw = sheet
            .get("columns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rows_raw = sheet
            .get("rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut headers: Vec<(String, String)> = Vec::new();
        for c in &cols_raw {
            match c {
                Value::String(s) => headers.push((s.clone(), String::new())),
                Value::Object(obj) => {
                    let h = obj
                        .get("header")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let fmt = obj
                        .get("format")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    headers.push((h, fmt));
                }
                other => headers.push((other.to_string(), String::new())),
            }
        }

        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><sheetData>"#,
        );

        let mut row_num = 1usize;
        if !headers.is_empty() {
            xml.push_str(&format!(r#"<row r="{row_num}">"#));
            for (c_idx, (h, _)) in headers.iter().enumerate() {
                let r = format!("{}{row_num}", col_name(c_idx));
                xml.push_str(&format!(
                    r#"<c r="{r}" s="1" t="inlineStr"><is><t>{}</t></is></c>"#,
                    xml_escape(h)
                ));
            }
            xml.push_str("</row>");
            row_num += 1;
        }

        for (row_idx, row) in rows_raw.iter().enumerate() {
            let cells = row.as_array().cloned().unwrap_or_default();
            xml.push_str(&format!(r#"<row r="{row_num}">"#));
            for (c_idx, cell_val) in cells.iter().enumerate() {
                let col_fmt = headers.get(c_idx).map(|(_, f)| f.as_str()).unwrap_or("");
                let r = format!("{}{row_num}", col_name(c_idx));
                match parse_cell_value(cell_val, col_fmt, highlight_inputs, allow_errors).map_err(
                    |error| {
                        format!(
                            "sheet {name:?} row {} col {}: {error}",
                            row_idx + 1,
                            c_idx + 1
                        )
                    },
                )? {
                    XlsxCell::Blank => {}
                    XlsxCell::Number(n, st) => {
                        xml.push_str(&format!(r#"<c r="{r}" s="{st}"><v>{n}</v></c>"#));
                    }
                    XlsxCell::Text(t, st) => {
                        xml.push_str(&format!(
                            r#"<c r="{r}" s="{st}" t="inlineStr"><is><t>{}</t></is></c>"#,
                            xml_escape(&t)
                        ));
                    }
                    XlsxCell::Formula(f, st, cached) => {
                        total_formulas += 1;
                        xml.push_str(&format!(r#"<c r="{r}" s="{st}"><f>{}</f>"#, xml_escape(&f)));
                        if let Some(value) = cached {
                            xml.push_str(&format!("<v>{value}</v>"));
                        }
                        xml.push_str("</c>");
                    }
                }
            }
            xml.push_str("</row>");
            row_num += 1;
        }
        xml.push_str("</sheetData></worksheet>");
        sheet_xmls.push((name, xml));
    }

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    let mut wb_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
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
    owned_entries.push((
        "xl/styles.xml".into(),
        xlsx_styles_xml().as_bytes().to_vec(),
    ));

    let refs: Vec<(&str, Vec<u8>)> = owned_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let bytes = write_zip_entries(&refs)?;
    Ok((bytes, sheet_xmls.len(), total_formulas))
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
