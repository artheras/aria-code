//! Bounded, read-only OOXML workbook parsing. Inputs are scoped bytes, never paths.
use flate2::bufread::DeflateDecoder;
use rawzip::{CompressionMethod, ZipArchive, ZipArchiveEntryWayfinder, ZipSliceArchive};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Read;
use time::{Date, Duration, Month, PrimitiveDateTime, Time};

const XML_LIMIT: usize = 16 * 1024 * 1024;
const ARCHIVE_XML_LIMIT: usize = 32 * 1024 * 1024;
const ENTRY_LIMIT: usize = 20_000;
const SHEET_LIMIT: usize = 64;
const WORKBOOK_CELLS: usize = 4_000_000;
const TEXT_LIMIT: usize = 256 * 1024;
const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

pub(super) struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub formula_count: usize,
    notes: Vec<String>,
}

struct Parts<'a> {
    archive: ZipSliceArchive<&'a [u8]>,
    files: HashMap<Vec<u8>, (ZipArchiveEntryWayfinder, CompressionMethod, u64, bool)>,
    remaining: usize,
}

impl<'a> Parts<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, String> {
        let invalid = "invalid or encrypted Excel workbook";
        let archive = ZipArchive::from_slice(bytes).map_err(|_| invalid)?;
        if archive.entries_hint() > ENTRY_LIMIT as u64 {
            return Err("Excel archive contains too many entries".into());
        }
        let mut files = HashMap::new();
        for entry in archive.entries() {
            let entry = entry.map_err(|_| invalid)?;
            if files.len() == ENTRY_LIMIT {
                return Err("Excel archive contains too many entries".into());
            }
            if files
                .insert(
                    entry.file_path().as_ref().to_vec(),
                    (
                        entry.wayfinder(),
                        entry.compression_method(),
                        entry.uncompressed_size_hint(),
                        entry.flags().is_encrypted(),
                    ),
                )
                .is_some()
            {
                return Err("duplicate Excel archive entry".into());
            }
        }
        Ok(Self {
            archive,
            files,
            remaining: ARCHIVE_XML_LIMIT,
        })
    }

    fn has(&self, name: &str) -> bool {
        self.files.contains_key(name.as_bytes())
    }

    fn read(&mut self, name: &str) -> Result<String, String> {
        let &(wayfinder, method, size, encrypted) = self
            .files
            .get(name.as_bytes())
            .ok_or_else(|| format!("missing Excel component: {name}"))?;
        let limit = XML_LIMIT.min(self.remaining);
        let too_large = "Excel XML exceeds decompression budget";
        if size > limit as u64 {
            return Err(too_large.into());
        }
        if encrypted {
            return Err("invalid or encrypted Excel workbook".into());
        }
        let entry = self
            .archive
            .get_entry(wayfinder)
            .map_err(|e| format!("invalid Excel component {name}: {e}"))?;
        let mut out = Vec::new();
        let read = match method {
            CompressionMethod::STORE => entry
                .verifying_reader(entry.data())
                .take(limit as u64 + 1)
                .read_to_end(&mut out),
            CompressionMethod::DEFLATE => entry
                .verifying_reader(DeflateDecoder::new(entry.data()))
                .take(limit as u64 + 1)
                .read_to_end(&mut out),
            _ => return Err("unsupported Excel ZIP compression".into()),
        };
        if out.len() > limit {
            return Err(too_large.into());
        }
        read.map_err(|e| format!("invalid Excel component {name}: {e}"))?;
        self.remaining -= out.len();
        String::from_utf8(out).map_err(|_| format!("invalid UTF-8 Excel component: {name}"))
    }
}

fn parse<'a>(xml: &'a str, name: &str) -> Result<Document<'a>, String> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 2_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| format!("invalid {name}: {e}"))
}

fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn child<'a, 'b>(node: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    node.children().find(|&n| named(n, name))
}

fn text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}

fn value(node: Node<'_, '_>, name: &str) -> String {
    child(node, name).map(text).unwrap_or_default()
}

fn target_path(raw: &str) -> Result<String, String> {
    let mut parts = if raw.starts_with('/') {
        Vec::new()
    } else {
        vec!["xl"]
    };
    for part in raw.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let normalized = parts.join("/");
    if !normalized.starts_with("xl/worksheets/") {
        return Err("invalid worksheet relationship target".into());
    }
    Ok(normalized)
}

pub(super) fn read(bytes: &[u8], max_rows: usize) -> Result<Vec<Sheet>, String> {
    let mut parts = Parts::new(bytes)?;
    let book = parts.read("xl/workbook.xml")?;
    let rels = parts.read("xl/_rels/workbook.xml.rels")?;
    let book = parse(&book, "workbook.xml")?;
    let rels = parse(&rels, "workbook.xml.rels")?;
    let mut targets = HashMap::new();
    for n in rels
        .root_element()
        .children()
        .filter(|&n| named(n, "Relationship"))
    {
        if n.attribute("TargetMode") == Some("External")
            || !n
                .attribute("Type")
                .unwrap_or_default()
                .ends_with("/worksheet")
        {
            continue;
        }
        targets.insert(
            n.attribute("Id").unwrap_or_default(),
            target_path(n.attribute("Target").unwrap_or_default())?,
        );
    }
    let mut shared = Vec::new();
    if parts.has("xl/sharedStrings.xml") {
        let data = parts.read("xl/sharedStrings.xml")?;
        let xml = parse(&data, "XLSX sharedStrings XML")?;
        for si in xml.root_element().descendants().filter(|&n| named(n, "si")) {
            if shared.len() >= 250_000 {
                return Err("XLSX sharedStrings exceeds item limit".into());
            }
            shared.push(
                si.descendants()
                    .filter(|&n| {
                        named(n, "t")
                            && !n
                                .ancestors()
                                .take_while(|&a| a != si)
                                .any(|a| named(a, "rPh"))
                    })
                    .map(text)
                    .collect::<String>(),
            );
        }
    }
    let mut date_styles = HashSet::new();
    if parts.has("xl/styles.xml") {
        if let Ok(style) = parts.read("xl/styles.xml") {
            if let Ok(style) = parse(&style, "styles.xml") {
                date_styles = date_formats(style.root_element());
            }
        }
    }
    let mut sheets = Vec::new();
    let mut cells = 0usize;
    let mut value_bytes = 0usize;
    if let Some(s) = child(book.root_element(), "sheets") {
        for (idx, n) in s.children().filter(|&n| named(n, "sheet")).enumerate() {
            if sheets.len() >= SHEET_LIMIT {
                break;
            }
            let Some(target) = n.attribute((REL_NS, "id")).and_then(|id| targets.get(id)) else {
                continue;
            };
            let name = n.attribute("name").unwrap_or_default().trim();
            let name = if name.is_empty() {
                format!("Sheet{}", idx + 1)
            } else {
                name.to_owned()
            };
            let data = parts.read(target)?;
            let worksheet = parse(&data, &format!("worksheet XML ({name})"))?;
            let sheet = read_sheet(
                &worksheet,
                name,
                &shared,
                &date_styles,
                max_rows,
                &mut value_bytes,
            )?;
            cells += sheet.rows.first().map_or(0, Vec::len) * sheet.rows.len();
            if cells > WORKBOOK_CELLS {
                return Err("Excel workbook exceeds the cell limit".into());
            }
            sheets.push(sheet);
        }
    }
    if sheets.is_empty() {
        return Err("Excel workbook contains no readable worksheets".into());
    }
    Ok(sheets)
}

fn date_formats(root: Node<'_, '_>) -> HashSet<usize> {
    let codes: HashMap<usize, &str> = child(root, "numFmts")
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|&n| named(n, "numFmt"))
        .filter_map(|n| {
            Some((
                n.attribute("numFmtId")?.parse().ok()?,
                n.attribute("formatCode")?,
            ))
        })
        .collect();
    child(root, "cellXfs")
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|&n| named(n, "xf"))
        .enumerate()
        .filter_map(|(idx, n)| {
            let id = n
                .attribute("numFmtId")
                .and_then(|v| v.parse().ok())
                .unwrap_or_default();
            let mut code = codes.get(&id).copied().unwrap_or_default().to_lowercase();
            while let Some((start, end)) = code.find('[').zip(code.find(']')).filter(|(s, e)| s < e)
            {
                code.replace_range(start..=end, "");
            }
            ((14..=22).contains(&id)
                || (45..=47).contains(&id)
                || (!code.contains(['#', '0', '?'])
                    && (code.contains("yy") || (code.contains('m') && code.contains('d')))))
            .then_some(idx)
        })
        .collect()
}

fn serial_date(serial: &str) -> Option<String> {
    let number: f64 = serial.parse().ok()?;
    if !(1.0..=2_958_465.0).contains(&number) {
        return None;
    }
    let days = number.floor() as i64;
    let fraction = number - days as f64;
    let base = Date::from_calendar_date(1899, Month::December, 31).ok()?;
    let base = PrimitiveDateTime::new(base, Time::MIDNIGHT);
    let timestamp = base
        .checked_add(Duration::days(days - i64::from(days > 60)))?
        .checked_add(Duration::seconds((fraction * 86_400.0).round() as i64))?;
    let date = format!(
        "{:04}-{:02}-{:02}",
        timestamp.year(),
        timestamp.month() as u8,
        timestamp.day()
    );
    if fraction < 1e-6 {
        Some(date)
    } else {
        Some(format!(
            "{date} {:02}:{:02}:{:02}",
            timestamp.hour(),
            timestamp.minute(),
            timestamp.second()
        ))
    }
}

fn col(reference: &str) -> Option<usize> {
    let mut index = 0usize;
    for ch in reference
        .bytes()
        .filter(|&b| b != b'$')
        .take_while(u8::is_ascii_alphabetic)
    {
        index = index
            .saturating_mul(26)
            .saturating_add((ch.to_ascii_uppercase() - b'A' + 1) as usize);
    }
    index.checked_sub(1)
}

fn read_sheet(
    document: &Document<'_>,
    name: String,
    shared: &[String],
    dates: &HashSet<usize>,
    max_rows: usize,
    value_bytes: &mut usize,
) -> Result<Sheet, String> {
    let mut sheet = Sheet {
        name,
        rows: Vec::new(),
        formula_count: 0,
        notes: Vec::new(),
    };
    let mut width = 0usize;
    for r in document
        .root_element()
        .descendants()
        .filter(|&n| named(n, "row"))
    {
        if sheet.rows.len() >= max_rows {
            break;
        }
        let mut row = Vec::<String>::new();
        let mut next = 0usize;
        let mut nonempty = false;
        for c in r.children().filter(|&n| named(n, "c")) {
            let reference = c.attribute("r").unwrap_or_default();
            let idx = col(reference).unwrap_or(next);
            if idx > 512 {
                continue;
            }
            next = idx + 1;
            if row.len() <= idx {
                row.resize(next, String::new());
            }
            let formula = value(c, "f");
            let formula = formula.trim();
            if !formula.is_empty() {
                sheet.formula_count += 1;
                if sheet.notes.len() < 12 {
                    let cell = if reference.is_empty() {
                        format!("col{}", idx + 1)
                    } else {
                        reference.to_owned()
                    };
                    sheet.notes.push(format!(
                        "{cell}={}",
                        formula.strip_prefix('=').unwrap_or(formula)
                    ));
                }
            }
            let raw = value(c, "v");
            let raw = raw.trim();
            let typ = c.attribute("t").unwrap_or_default();
            let mut val = match typ {
                "s" => raw
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| shared.get(i))
                    .cloned()
                    .unwrap_or_default(),
                "inlineStr" => child(c, "is")
                    .map(|n| {
                        let plain = value(n, "t");
                        if !plain.is_empty() {
                            plain
                        } else {
                            n.children()
                                .filter(|&r| named(r, "r"))
                                .map(|r| value(r, "t"))
                                .collect()
                        }
                    })
                    .unwrap_or_default(),
                "b" if !raw.is_empty() => if raw == "1" || raw.eq_ignore_ascii_case("true") {
                    "TRUE"
                } else {
                    "FALSE"
                }
                .into(),
                "" | "n"
                    if dates.contains(
                        &c.attribute("s")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or_default(),
                    ) =>
                {
                    serial_date(raw).unwrap_or_else(|| raw.into())
                }
                _ => raw.into(),
            };
            if val.is_empty() && !formula.is_empty() {
                val = format!("={}", formula.strip_prefix('=').unwrap_or(formula));
            }
            *value_bytes += val.len();
            if *value_bytes > ARCHIVE_XML_LIMIT {
                return Err("Excel workbook exceeds the decoded text limit".into());
            }
            nonempty |= !val.trim().is_empty();
            row[idx] = val;
        }
        if nonempty {
            width = width.max(row.len());
            if width * (sheet.rows.len() + 1) > WORKBOOK_CELLS {
                return Err("Excel workbook exceeds the cell limit".into());
            }
            sheet.rows.push(row);
        }
    }
    for row in &mut sheet.rows {
        row.resize(width, String::new());
    }
    Ok(sheet)
}

pub(super) fn select(sheets: &[Sheet], requested: &str) -> Result<usize, String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Ok(sheets.iter().position(|s| !s.rows.is_empty()).unwrap_or(0));
    }
    let pattern = regex::Regex::new(&format!(r"(?i)\A{}\z", regex::escape(requested)))
        .map_err(|_| "invalid Excel worksheet name")?;
    sheets
        .iter()
        .position(|s| pattern.is_match(&s.name))
        .ok_or_else(|| {
            let names = sheets
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "sheet {} not found; available sheets: {names}",
                serde_json::Value::String(requested.into())
            )
        })
}

pub(super) fn document_text(bytes: &[u8]) -> Result<String, String> {
    let sheets = read(bytes, 2_000)?;
    let mut text = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if sheet.rows.is_empty() && sheet.formula_count == 0 {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = writeln!(
            text,
            "[Sheet {}: {} ({} rows)]",
            idx + 1,
            sheet.name,
            sheet.rows.len()
        );
        if sheet.formula_count > 0 {
            let _ = writeln!(
                text,
                "[Formulas: {} cells; sample: {}]",
                sheet.formula_count,
                sheet.notes.join("; ")
            );
        }
        for row in &sheet.rows {
            for (idx, cell) in row.iter().enumerate() {
                if idx != 0 {
                    text.push('\t');
                }
                text.push_str(&cell.replace("\r\n", " ").replace('\n', " "));
            }
            text.push('\n');
            if text.len() > TEXT_LIMIT {
                return Err("extracted Excel workbook text exceeds 256 KiB; inspect individual sheets with inspect_data".into());
            }
        }
    }
    if text.is_empty() {
        return Err("Excel workbook has no extractable cell values".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::office_write::write_zip_entries;

    #[test]
    fn rejects_duplicate_zip_entries_and_limits_decompression() {
        let duplicate = write_zip_entries(&[
            ("xl/workbook.xml", b"a".to_vec()),
            ("xl/workbook.xml", b"b".to_vec()),
        ])
        .unwrap();
        assert!(
            matches!(Parts::new(&duplicate), Err(message) if message == "duplicate Excel archive entry")
        );

        let archive = write_zip_entries(&[("xl/workbook.xml", b"<workbook/>".to_vec())]).unwrap();
        let mut parts = Parts::new(&archive).unwrap();
        parts.remaining = 3;
        assert_eq!(
            parts.read("xl/workbook.xml").unwrap_err(),
            "Excel XML exceeds decompression budget"
        );
    }

    #[test]
    fn does_not_accept_nonworksheet_relationships_or_dtd() {
        assert_eq!(
            target_path("/xl/worksheets/custom.xml").unwrap(),
            "xl/worksheets/custom.xml"
        );
        assert!(target_path("worksheets/../../docProps/core.xml").is_err());
        assert!(parse(
            "<!DOCTYPE x [<!ENTITY e 'text'>]><x>&e;</x>",
            "workbook.xml"
        )
        .is_err());
    }

    #[test]
    fn preserves_serial_date_and_fraction_conversion() {
        assert_eq!(serial_date("59").as_deref(), Some("1900-02-28"));
        assert_eq!(serial_date("60").as_deref(), Some("1900-03-01"));
        assert_eq!(serial_date("61").as_deref(), Some("1900-03-01"));
        assert_eq!(
            serial_date("45292.5").as_deref(),
            Some("2024-01-01 12:00:00")
        );
        assert_eq!(serial_date("2958465").as_deref(), Some("9999-12-31"));
        assert!(serial_date("NaN").is_none());
    }
}
