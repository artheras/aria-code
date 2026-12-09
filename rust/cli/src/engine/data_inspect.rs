//! Native structured dataset profiler (`inspect_data`), migrated from Go `data_summarizer.go`.
//!
//! Summarizes CSV, TSV, JSON, JSONL, and XLSX files into schema, null rates,
//! numeric min/max/avg, top categories, and head samples without flooding context.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

#[derive(Default)]
struct ColStats {
    name: String,
    total_count: usize,
    null_count: usize,
    int_count: usize,
    float_count: usize,
    bool_count: usize,
    min_val: Option<f64>,
    max_val: Option<f64>,
    sum_val: f64,
    num_count: usize,
    freq: HashMap<String, usize>,
}

impl ColStats {
    fn observe(&mut self, raw: &str) {
        self.total_count += 1;
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "null" | "none" | "na" | "n/a" | "nan"
            )
        {
            self.null_count += 1;
            return;
        }
        if matches!(trimmed.to_ascii_lowercase().as_str(), "true" | "false") {
            self.bool_count += 1;
        } else if let Ok(v) = trimmed.parse::<i64>() {
            self.int_count += 1;
            let f = v as f64;
            self.record_num(f);
        } else if let Ok(f) = trimmed.parse::<f64>() {
            if f.is_finite() {
                self.float_count += 1;
                self.record_num(f);
            }
        }
        if self.freq.len() < 200 {
            *self.freq.entry(trimmed.to_owned()).or_insert(0) += 1;
        }
    }

    fn record_num(&mut self, f: f64) {
        self.num_count += 1;
        self.sum_val += f;
        self.min_val = Some(self.min_val.map_or(f, |m| m.min(f)));
        self.max_val = Some(self.max_val.map_or(f, |m| m.max(f)));
    }

    fn inferred_type(&self) -> &'static str {
        let non_null = self.total_count.saturating_sub(self.null_count);
        if non_null == 0 {
            return "string";
        }
        if self.int_count == non_null {
            "integer"
        } else if self.int_count + self.float_count == non_null {
            "float"
        } else if self.bool_count == non_null {
            "boolean"
        } else {
            "string"
        }
    }

    fn stats_summary(&self) -> String {
        if matches!(self.inferred_type(), "integer" | "float") && self.num_count > 0 {
            let min = self.min_val.unwrap_or(0.0);
            let max = self.max_val.unwrap_or(0.0);
            let avg = self.sum_val / (self.num_count as f64);
            return format!("min={min:.2}, max={max:.2}, avg={avg:.2}");
        }
        let mut pairs: Vec<(&String, &usize)> = self.freq.iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let top: Vec<String> = pairs
            .into_iter()
            .take(3)
            .map(|(k, v)| format!("{k} ({v})"))
            .collect();
        if top.is_empty() {
            "—".to_owned()
        } else {
            top.join(", ")
        }
    }
}

pub(super) type Table = (Vec<String>, Vec<Vec<String>>);

// Records may span physical lines. Keep ragged rows, empty values, and
// escaped quotes, matching the caller's existing CSV tool behavior.
pub(super) fn parse_delimited(text: &str, delim: char, max_rows: usize) -> Result<Table, String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut rows = Vec::new();
    let mut cells = 0usize;
    let mut quoted = false;
    let mut started = false;
    // Normalize CRLF before the quote parser looks ahead for record ends.
    let mut raw = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut chars = std::iter::from_fn(move || {
        let ch = raw.next()?;
        if ch == '\r' && raw.peek() == Some(&'\n') {
            raw.next();
            Some('\n')
        } else {
            Some(ch)
        }
    })
    .peekable();
    while let Some(ch) = chars.next() {
        if quoted {
            match ch {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' if chars
                    .peek()
                    .is_none_or(|&next| next == delim || next == '\n') =>
                {
                    quoted = false;
                }
                _ => field.push(ch),
            }
        } else if ch == '"' && field.is_empty() {
            quoted = true;
            started = true;
        } else if ch == delim {
            if fields.len() >= 512 {
                return Err("dataset has too many columns".into());
            }
            fields.push(std::mem::take(&mut field));
            started = true;
        } else if ch == '\n' {
            if started {
                fields.push(std::mem::take(&mut field));
                cells += fields.len();
                if cells > 2_000_000 {
                    return Err("dataset has too many cells".into());
                }
                rows.push(std::mem::take(&mut fields));
                started = false;
                if rows.len() > max_rows {
                    break;
                }
            }
        } else {
            field.push(ch);
            started = true;
        }
    }
    if started {
        fields.push(field);
        rows.push(fields);
    }
    if rows.is_empty() {
        return Err("Dataset is empty".into());
    }
    let header = rows.remove(0);
    Ok((header, rows))
}

pub(super) fn json_scalar(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_json_records(
    objects: &[serde_json::Map<String, Value>],
    max_rows: usize,
) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    if objects.is_empty() {
        return Err("JSON dataset contains no records".into());
    }
    let mut col_set = BTreeMap::<String, usize>::new();
    for obj in objects.iter().take(max_rows) {
        for key in obj.keys() {
            let next_idx = col_set.len();
            col_set.entry(key.clone()).or_insert(next_idx);
        }
    }
    let mut ordered: Vec<(String, usize)> = col_set.into_iter().collect();
    ordered.sort_by_key(|(_, idx)| *idx);
    let headers: Vec<String> = ordered.into_iter().map(|(k, _)| k).collect();
    let rows = objects
        .iter()
        .take(max_rows)
        .map(|obj| {
            headers
                .iter()
                .map(|h| obj.get(h).map(json_scalar).unwrap_or_default())
                .collect()
        })
        .collect();
    Ok((headers, rows))
}

pub fn inspect_data(
    workspace: &Path,
    path: &Path,
    max_rows: usize,
    head_limit: usize,
) -> Result<Value, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let max_rows = max_rows.clamp(1, 50_000);

    let (headers, rows) = match ext.as_str() {
        "csv" => {
            let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read CSV: {e}"))?;
            parse_delimited(&raw, ',', max_rows)?
        }
        "tsv" => {
            let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read TSV: {e}"))?;
            parse_delimited(&raw, '\t', max_rows)?
        }
        "json" => {
            let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read JSON: {e}"))?;
            let val: Value =
                serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON dataset: {e}"))?;
            let arr = val
                .as_array()
                .ok_or_else(|| "JSON dataset must be an array of objects".to_owned())?;
            let objs: Vec<_> = arr.iter().filter_map(|v| v.as_object().cloned()).collect();
            parse_json_records(&objs, max_rows)?
        }
        "jsonl" | "ndjson" => {
            let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read JSONL: {e}"))?;
            let objs: Vec<_> = raw
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(max_rows)
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|v| v.as_object().cloned())
                .collect();
            parse_json_records(&objs, max_rows)?
        }
        "xlsx" | "xlsm" => {
            let bytes = fs::read(path).map_err(|e| format!("Failed to read XLSX: {e}"))?;
            let text = super::office_read::extract_office_text(&bytes, &ext)?;
            let mut lines = text
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with("=== Sheet:"));
            let Some(header_line) = lines.next() else {
                return Err("XLSX sheet has no tabular rows".into());
            };
            let headers = header_line.split('\t').map(str::to_owned).collect();
            let rows = lines
                .take(max_rows)
                .map(|line| line.split('\t').map(str::to_owned).collect())
                .collect();
            (headers, rows)
        }
        other => {
            return Err(format!(
                "Unsupported data format `.{other}`; supported: csv, tsv, json, jsonl, xlsx, xlsm"
            ));
        }
    };

    let mut stats: Vec<ColStats> = headers
        .iter()
        .map(|h| ColStats {
            name: h.clone(),
            ..Default::default()
        })
        .collect();
    for row in &rows {
        for (idx, col) in stats.iter_mut().enumerate() {
            let cell = row.get(idx).map(String::as_str).unwrap_or("");
            col.observe(cell);
        }
    }

    let mut md = format!(
        "### Dataset Summary (`{}`)\n- Rows profiled: {}\n- Columns: {}\n\n| Column | Type | Null% | Stats / Top Values |\n| --- | --- | --- | --- |\n",
        path.strip_prefix(workspace).unwrap_or(path).display(),
        rows.len(),
        headers.len()
    );
    for col in &stats {
        let null_pct = if col.total_count == 0 {
            0.0
        } else {
            (col.null_count as f64) * 100.0 / (col.total_count as f64)
        };
        md.push_str(&format!(
            "| {} | {} | {:.1}% | {} |\n",
            col.name.replace('|', "\\|"),
            col.inferred_type(),
            null_pct,
            col.stats_summary().replace('|', "\\|")
        ));
    }
    if head_limit > 0 && !rows.is_empty() {
        md.push_str("\n#### Head Sample\n| ");
        md.push_str(
            &headers
                .iter()
                .map(|h| h.replace('|', "\\|"))
                .collect::<Vec<_>>()
                .join(" | "),
        );
        md.push_str(" |\n| ");
        md.push_str(&vec!["---"; headers.len()].join(" | "));
        md.push_str(" |\n");
        for row in rows.iter().take(head_limit) {
            let cells: Vec<String> = (0..headers.len())
                .map(|idx| {
                    row.get(idx)
                        .map(|s| s.replace('|', "\\|"))
                        .unwrap_or_default()
                })
                .collect();
            md.push_str(&format!("| {} |\n", cells.join(" | ")));
        }
    }

    Ok(json!({
        "summary": md,
        "row_count": rows.len(),
        "col_count": headers.len(),
        "columns": headers,
        "path": path.to_string_lossy(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_multiline_records_accept_lf_and_crlf() {
        let lf = "Desk,Amount,Note\nResearch,5,\"two\nlines\"\nResearch,7,plain\n";
        let crlf = lf.replace('\n', "\r\n");
        let expected = parse_delimited(lf, ',', 5).unwrap();
        let actual = parse_delimited(&crlf, ',', 5).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.1.len(), 2);
        assert_eq!(actual.1[0][2], "two\nlines");
        assert_eq!(actual.1[1][1], "7");
    }

    #[test]
    fn profiles_csv_and_jsonl_datasets() {
        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("sales.csv");
        fs::write(
            &csv_path,
            "region,units,price\nUS,10,2.5\nEU,20,3.5\nUS,,4.0\n",
        )
        .unwrap();
        let res = inspect_data(dir.path(), &csv_path, 100, 2).unwrap();
        assert_eq!(res["row_count"], 3);
        assert_eq!(res["col_count"], 3);
        let summary = res["summary"].as_str().unwrap();
        assert!(summary.contains("integer"));
        assert!(summary.contains("US (2)"));

        let jsonl_path = dir.path().join("events.jsonl");
        fs::write(
            &jsonl_path,
            "{\"ok\":true,\"latency\":12}\n{\"ok\":false,\"latency\":18}\n",
        )
        .unwrap();
        let res_j = inspect_data(dir.path(), &jsonl_path, 100, 2).unwrap();
        assert_eq!(res_j["row_count"], 2);
        assert!(res_j["summary"].as_str().unwrap().contains("boolean"));
    }
}
