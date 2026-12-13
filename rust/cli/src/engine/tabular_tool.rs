//! Read-only tabular tool protocol. The Go host opens the scoped file;
//! the worker sees only a validated format, edit-free options, and bytes.

use super::data_inspect::{json_scalar, parse_delimited, Table};
use super::workbook;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{BufRead, Read, Write};
use std::sync::OnceLock;

const MAX_META: u64 = 8 * 1024;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ROWS: usize = 50_000;
const MAX_COLS: usize = 513;
const MAX_CELLS: usize = 2_000_000;
const MAX_REPLY: usize = 512 * 1024;

pub fn aggregate_data_file(path: &std::path::Path, args: &Value) -> Result<Value, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "csv" | "tsv" | "txt" | "jsonl" | "xlsx" | "xlsm"
    ) {
        return Err(format!("unsupported tabular format '.{ext}'"));
    }
    let meta_len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if meta_len > MAX_BYTES {
        return Err("tabular input exceeds 32 MiB".into());
    }
    let mut meta = serde_json::Map::new();
    meta.insert("op".into(), Value::String("aggregate_data".into()));
    meta.insert("format".into(), Value::String(ext));
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        meta.insert("name".into(), Value::String(name.to_string()));
    }
    for key in ["group_by", "metric", "function", "top_n", "sheet"] {
        if let Some(v) = args.get(key) {
            meta.insert(key.into(), v.clone());
        }
    }
    let mut header = serde_json::to_vec(&Value::Object(meta)).map_err(|e| e.to_string())?;
    header.push(b'\n');
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let chained = std::io::BufReader::new(std::io::Read::chain(std::io::Cursor::new(header), file));
    request(chained)
}

pub fn run_host(input: impl BufRead, mut output: impl Write) -> Result<(), String> {
    let reply = match request(input) {
        Ok(data) => json!({"ok": true, "result": data}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    let encoded = serde_json::to_vec(&reply).map_err(|e| e.to_string())?;
    if encoded.len() > MAX_REPLY {
        output
            .write_all(b"{\"ok\":false,\"error\":\"tabular result exceeds 512 KiB\"}\n")
            .map_err(|e| e.to_string())?;
    } else {
        output.write_all(&encoded).map_err(|e| e.to_string())?;
        output.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn request(mut input: impl BufRead) -> Result<Value, String> {
    let mut header = Vec::new();
    (&mut input)
        .take(MAX_META + 1)
        .read_until(b'\n', &mut header)
        .map_err(|_| "could not read tabular arguments")?;
    if header.len() as u64 > MAX_META || header.last() != Some(&b'\n') {
        return Err("invalid or oversized tabular arguments".into());
    }
    let meta: Value = serde_json::from_slice(&header).map_err(|_| "invalid tabular arguments")?;
    let op = field(&meta, "op");
    if !matches!(op, "inspect_data" | "aggregate_data" | "read_workbook_text") {
        return Err("unsupported tabular operation".into());
    }
    let mut payload = Vec::new();
    input
        .take(MAX_BYTES + 1)
        .read_to_end(&mut payload)
        .map_err(|_| "could not read tabular data")?;
    if payload.len() as u64 > MAX_BYTES {
        return Err("tabular input exceeds 32 MiB".into());
    }
    let aggregate = op == "aggregate_data";
    let max_rows = if aggregate {
        MAX_ROWS + 1
    } else {
        bounded_int(&meta, "max_rows", 10_000, 1, MAX_ROWS)
    };
    let fmt = field(&meta, "format");
    let excel = matches!(fmt, "xlsx" | "xlsm");
    if op == "read_workbook_text" {
        if !excel {
            return Err("unsupported workbook format".into());
        }
        return Ok(json!({"text_base64": STANDARD.encode(workbook::document_text(&payload)?)}));
    }
    let mut sheet = None;
    let (headers, mut rows) = if excel {
        let mut sheets = workbook::read(&payload, max_rows + 1)?;
        let idx = workbook::select(&sheets, field(&meta, "sheet"))?;
        let names = sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        let selected = sheets.swap_remove(idx);
        let mut values = selected.rows;
        if values.is_empty() {
            return Err("Excel worksheet has no rows".into());
        }
        sheet = Some((selected.name, names, selected.formula_count as u64));
        (values.remove(0), values)
    } else {
        let text = std::str::from_utf8(&payload).map_err(|_| "dataset must be UTF-8 text")?;
        parse_text(text, fmt, max_rows, aggregate)?
    };
    if aggregate && rows.len() > MAX_ROWS {
        return Err("aggregation exceeds 50000 rows; use a smaller dataset".into());
    }
    rows.truncate(max_rows);
    if headers.is_empty() {
        return Err("dataset has no columns or headers".into());
    }
    if headers.len() > MAX_COLS
        || rows.iter().any(|r| r.len() > MAX_COLS)
        || headers.len().saturating_mul(rows.len()) > MAX_CELLS
    {
        return Err("dataset exceeds the column or cell limit".into());
    }
    if aggregate {
        return group(&meta, &headers, &rows);
    }
    let head = bounded_int(&meta, "head", 5, 0, 50);
    Ok(profile(field(&meta, "name"), &headers, &rows, head, sheet))
}

fn field<'a>(obj: &'a Value, name: &str) -> &'a str {
    obj.get(name).and_then(Value::as_str).unwrap_or("").trim()
}

fn bounded_int(obj: &Value, name: &str, default: usize, min: usize, max: usize) -> usize {
    obj.get(name)
        .and_then(Value::as_f64)
        .filter(|v| *v >= min as f64)
        .map(|n| (n as usize).clamp(min, max))
        .unwrap_or(default)
}

fn parse_text(text: &str, fmt: &str, limit: usize, aggregate: bool) -> Result<Table, String> {
    if matches!(fmt, "csv" | "tsv" | "txt") {
        let sample = &text.as_bytes()[..text.len().min(2048)];
        let count = |key| sample.iter().filter(|&&b| b == key).count();
        let delim = if fmt == "tsv" || count(b'\t') > count(b',') {
            '\t'
        } else if count(b';') > count(b',') {
            ';'
        } else {
            ','
        };
        return parse_delimited(text, delim, limit);
    }
    let parsed: Vec<Map<String, Value>> = match fmt {
        "jsonl" => text
            .lines()
            .filter_map(|s| serde_json::from_str(s).ok())
            .take(limit)
            .collect(),
        "json" if !aggregate => {
            bound_json_records(text)?;
            serde_json::from_str(text)
                .map_err(|e| format!("json is not an array of objects: {e}"))?
        }
        _ => return Err(format!("unsupported tabular format '{fmt}'")),
    };
    let first_nonempty = parsed
        .iter()
        .position(|obj| !obj.is_empty())
        .unwrap_or(parsed.len());
    let keys = if aggregate {
        parsed.get(first_nonempty).into_iter().collect::<Vec<_>>()
    } else {
        parsed.iter().collect()
    };
    let mut seen = BTreeSet::new();
    let mut columns = Vec::new();
    for row in keys {
        for key in row.keys() {
            if seen.insert(key) {
                columns.push(key.clone());
            }
            if columns.len() > MAX_COLS {
                return Err("dataset has too many columns".into());
            }
        }
    }
    if parsed.len().min(limit).saturating_mul(columns.len()) > MAX_CELLS {
        return Err("dataset has too many cells".into());
    }
    let rows = parsed
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, row)| {
            if aggregate && index < first_nonempty {
                return Vec::new();
            }
            columns
                .iter()
                .map(|key| row.get(key).map(json_scalar).unwrap_or_default())
                .collect()
        })
        .collect();
    Ok((columns, rows))
}

// An inexpensive preflight avoids building a huge Vec for a tiny-text array
// of empty or near-empty objects. serde_json still validates the actual grammar.
fn bound_json_records(text: &str) -> Result<(), String> {
    if !text.trim_start().starts_with('[') {
        return Err("json is not an array of objects".into());
    }
    let (mut depth, mut records) = (0usize, 1usize);
    let (mut quoted, mut escaped) = (false, false);
    for b in text.bytes() {
        if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
            continue;
        }
        match b {
            b'"' => quoted = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 1 => {
                records += 1;
                if records > MAX_ROWS {
                    return Err(
                        "JSON dataset exceeds 50000 records; use JSONL or a smaller dataset".into(),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn finite(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn md(s: &str) -> String {
    s.replace('|', "\\|")
        .replace(['\n', '\r'], " ")
        .replace('\x60', "'")
}

fn dated(s: &str) -> bool {
    static DATE: OnceLock<regex::Regex> = OnceLock::new();
    DATE.get_or_init(|| regex::Regex::new(r"^(?:[0-9]{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12][0-9]|3[01])(?:[ T][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})?)?|(?:0[1-9]|1[0-2])/(?:0[1-9]|[12][0-9]|3[01])/[0-9]{4})$").unwrap()).is_match(s)
}

fn profile(
    name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    head: usize,
    sheet: Option<(String, Vec<String>, u64)>,
) -> Value {
    let mut out = format!("### Dataset Profile: \x60{}\x60\n", md(name));
    if let Some((sheet, all, formula)) = &sheet {
        let _ = writeln!(
            out,
            "- **Sheet**: \x60{}\x60 (Sheets: {}) | **Formulas**: {formula}",
            md(sheet),
            md(&all.join(", "))
        );
    }
    let _ = writeln!(out,"- **Rows Sampled**: {} | **Columns**: {}\n\n| Column | Type | Null% | Min / Stats | Max / Top Values |\n| :--- | :--- | :--- | :--- | :--- |", rows.len(), headers.len());
    for (i, h) in headers.iter().enumerate() {
        let (mut null, mut num) = (0, 0);
        let (mut min, mut max, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
        let mut categories = BTreeMap::<&str, usize>::new();
        for row in rows {
            let value = row.get(i).map_or("", |s| s.trim());
            if value.is_empty()
                || ["null", "none", "nan"]
                    .iter()
                    .any(|s| value.eq_ignore_ascii_case(s))
            {
                null += 1;
                continue;
            }
            if let Some(x) = finite(value) {
                (min, max, sum, num) = (min.min(x), max.max(x), sum + x, num + 1);
            }
            if categories.len() < 200 {
                *categories.entry(value).or_default() += 1;
            }
        }
        let valid = rows.len() - null;
        let (kind, a, b) = if valid == 0 {
            ("empty", "-".into(), "-".into())
        } else if valid == num && sum.is_finite() {
            let kind = if min.fract() == 0.0 && max.fract() == 0.0 {
                "integer"
            } else {
                "float"
            };
            (
                kind,
                format!("min: {min:.2} (avg: {:.2})", sum / valid as f64),
                format!("max: {max:.2}"),
            )
        } else {
            let kind = if !categories.is_empty() && categories.keys().all(|s| dated(s)) {
                "datetime"
            } else {
                "string"
            };
            let count = categories.len();
            let mut ranked: Vec<_> = categories.into_iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let values = ranked
                .iter()
                .take(2)
                .map(|(s, n)| format!("{} ({n})", md(s)))
                .collect::<Vec<_>>()
                .join(", ");
            (kind, format!("{count} distinct"), values)
        };
        let pct = if rows.is_empty() {
            0.0
        } else {
            100.0 * null as f64 / rows.len() as f64
        };
        let _ = writeln!(
            out,
            "| **{}** | \x60{kind}\x60 | {pct:.1}% | {a} | {b} |",
            md(h)
        );
    }
    if head > 0 && !rows.is_empty() {
        let _ = writeln!(out, "\n#### Sample Rows (Top {}):", head.min(rows.len()));
        let _ = writeln!(
            out,
            "| {} |",
            headers
                .iter()
                .map(|s| md(s))
                .collect::<Vec<_>>()
                .join(" | ")
        );
        let _ = writeln!(out, "|{}", " --- |".repeat(headers.len()));
        for row in rows.iter().take(head) {
            let cells = (0..headers.len())
                .map(|i| {
                    let s = row.get(i).map(String::as_str).unwrap_or_default();
                    let value = if s.len() > 30 {
                        let mut at = 27;
                        while !s.is_char_boundary(at) {
                            at -= 1;
                        }
                        format!("{}...", &s[..at])
                    } else {
                        s.to_owned()
                    };
                    md(&value)
                })
                .collect::<Vec<_>>();
            let _ = writeln!(out, "| {} |", cells.join(" | "));
        }
    }
    let mut result =
        json!({"summary":out,"row_count":rows.len(),"col_count":headers.len(),"columns":headers});
    if let Some((name, sheets, formula)) = sheet {
        result["sheet"] = json!(name);
        result["sheets"] = json!(sheets);
        result["formula_count"] = json!(formula);
    }
    result
}

#[derive(Default)]
struct Stats {
    count: usize,
    sum: f64,
    min: Option<f64>,
    max: Option<f64>,
}

fn group(meta: &Value, headers: &[String], rows: &[Vec<String>]) -> Result<Value, String> {
    let by = field(meta, "group_by");
    let metric = field(meta, "metric");
    let mut op = field(meta, "function").to_ascii_lowercase();
    if op.is_empty() {
        op = "count".into();
    }
    if !matches!(op.as_str(), "count" | "sum" | "avg" | "min" | "max") {
        return Err("unsupported aggregate function; use count, sum, avg, min or max".into());
    }
    if by.is_empty() {
        return Err("aggregate_data requires 'group_by' parameter".into());
    }
    if op != "count" && metric.is_empty() {
        return Err(format!(
            "aggregate function '{op}' requires 'metric' parameter"
        ));
    }
    let pos = |n: &str| {
        let lower = n.to_lowercase();
        headers
            .iter()
            .rposition(|h| h.eq_ignore_ascii_case(n) || h.to_lowercase() == lower)
    };
    let i = pos(by).ok_or_else(|| format!("group_by column '{by}' not found"))?;
    let j = (!metric.is_empty()).then(|| pos(metric)).flatten();
    if op != "count" && j.is_none() {
        return Err(format!("metric column '{metric}' not found"));
    }

    let mut groups = BTreeMap::<&str, Stats>::new();
    for row in rows {
        let Some(raw) = row.get(i) else { continue };
        let name = raw.trim();
        let s = groups
            .entry(if name.is_empty() { "(null)" } else { name })
            .or_default();
        s.count += 1;
        if let Some(value) = j.and_then(|j| row.get(j)).and_then(|s| finite(s.trim())) {
            s.sum += value;
            s.min = Some(s.min.map_or(value, |v| v.min(value)));
            s.max = Some(s.max.map_or(value, |v| v.max(value)));
        }
    }
    let mut ranking = Vec::with_capacity(groups.len());
    for (&name, s) in &groups {
        let raw = match op.as_str() {
            "sum" => s.sum,
            // The existing tool divides by every row in the group, including missing metrics.
            "avg" => s.sum / s.count as f64,
            "min" => s.min.unwrap_or(0.0),
            "max" => s.max.unwrap_or(0.0),
            _ => s.count as f64,
        };
        let val = (raw * 100.0).round() / 100.0;
        if !val.is_finite() {
            return Err("aggregate result is outside finite range".into());
        }
        ranking.push((name, s.count, val));
    }
    ranking.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(b.0)));
    ranking.truncate(bounded_int(meta, "top_n", 20, 1, 100));
    let name = op.to_ascii_uppercase();
    let by_md = md(by);
    let metric_md = md(metric);
    let mut table = format!("### Aggregation: {name} by {by_md}\n\n| {by_md} | Count | {name}({metric_md}) |\n|---|---|---|\n");
    let mut results = Vec::new();
    for (k, count, v) in ranking {
        let _ = writeln!(table, "| {} | {count} | {v:.2} |", md(k));
        results.push(json!({"group":k,"count":count,"value":v}));
    }
    let top = if results.is_empty() {
        Value::Null
    } else {
        json!(results)
    };
    Ok(
        json!({"total_rows":rows.len(),"groups_count":groups.len(),"group_by":by,"metric":metric,"function":op,"top_results":top,"markdown_table":table}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn host(meta: Value, text: &str) -> Value {
        let bytes = format!("{meta}\n{text}");
        let mut result = Vec::new();
        run_host(Cursor::new(bytes.into_bytes()), &mut result).unwrap();
        serde_json::from_slice(&result).unwrap()
    }

    #[test]
    fn preserves_average_denominator_and_jsonl_empty_prefix() {
        let result = host(
            json!({"op":"aggregate_data","format":"jsonl",
            "group_by":"desk","metric":"amount","function":"avg"}),
            "{}\n{\"desk\":\"A\",\"amount\":12}\n{\"desk\":\"A\",\"amount\":null}\n",
        );
        assert_eq!(result["result"]["total_rows"], 3);
        assert_eq!(
            result["result"]["top_results"],
            json!([{"group":"A","count":2,"value":6.0}])
        );
    }

    #[test]
    fn rejects_unrecognized_functions_and_does_not_open_a_path() {
        let result = host(
            json!({"op":"aggregate_data","format":"csv","group_by":"desk",
            "metric":"value","function":"invalid","path":"/some/source.csv"}),
            "desk,value\nA,12\n",
        );
        assert_eq!(result["ok"], false);
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("unsupported aggregate function"));
        assert_eq!(
            host(
                json!({"op":"inspect_data","format":"csv","path":"a.csv"}),
                ""
            )["ok"],
            false
        );
    }

    #[test]
    fn json_record_preflight_counts_only_top_level_records() {
        assert!(bound_json_records(r#"[{"sample":"[,]", "records":[1,2,3]},{}]"#).is_ok());
        let over = format!("[{}{{}}]", "{},".repeat(MAX_ROWS));
        assert!(bound_json_records(&over)
            .unwrap_err()
            .contains("50000 records"));
    }
}
