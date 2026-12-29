//! Compatibility for the old map-shaped, file-based strategy backtest CLI.
//! The engine owns the computation; this module owns ordered input and JSON I/O.

use aria_quant::{run_engine_backtest, EngineBacktestRequest, EngineBar, EngineSeries};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

const MAX_INPUT_BYTES: u64 = 32 * 1024 * 1024;
const USAGE: &str = "usage: aria-runtime backtest --input data.json";

#[derive(Deserialize)]
struct FileRequest {
    #[serde(deserialize_with = "ordered_series")]
    data: Vec<EngineSeries>,
    strategy: Option<String>,
    starting_cash: Option<f64>,
    commission: Option<f64>,
    slippage: Option<f64>,
    periods_per_year: Option<usize>,
    fast: Option<usize>,
    slow: Option<usize>,
    weight: Option<f64>,
}

// The former CLI decoded into Go value fields: missing or null fields were
// forwarded as zero values. Keep this at the compatibility boundary.
#[derive(Default, Deserialize)]
struct FileBar {
    date: Option<String>,
    open: Option<f64>,
    high: Option<f64>,
    low: Option<f64>,
    close: Option<f64>,
    volume: Option<f64>,
}

impl From<FileBar> for EngineBar {
    fn from(b: FileBar) -> Self {
        Self {
            date: b.date.unwrap_or_default(),
            open: b.open.unwrap_or_default(),
            high: b.high.unwrap_or_default(),
            low: b.low.unwrap_or_default(),
            close: b.close.unwrap_or_default(),
            volume: b.volume.unwrap_or_default(),
        }
    }
}

fn ordered_series<'de, D>(deserializer: D) -> Result<Vec<EngineSeries>, D::Error>
where
    D: Deserializer<'de>,
{
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<EngineSeries>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object of symbol/bar arrays")
        }

        fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
        where
            M: MapAccess<'de>,
        {
            let mut result = Vec::new();
            let mut seen = HashSet::new();
            // serde_json::Value's object map would reorder symbols and
            // silently collapse duplicate keys.
            while let Some(symbol) = map.next_key::<String>()? {
                if !seen.insert(symbol.clone()) {
                    return Err(de::Error::custom("invalid or duplicate symbol"));
                }
                let bars = map.next_value::<Vec<Option<FileBar>>>()?;
                result.push(EngineSeries {
                    symbol,
                    bars: bars
                        .into_iter()
                        .map(|bar| bar.unwrap_or_default().into())
                        .collect(),
                });
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Ordered)
}

fn read_request(path: &Path) -> Result<EngineBacktestRequest, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("could not read backtest input: {e}"))?;
    if !metadata.is_file() {
        return Err("backtest input must be a regular file".into());
    }
    if metadata.len() > MAX_INPUT_BYTES {
        return Err("backtest input exceeds 32 MiB".into());
    }
    let input = File::open(path).map_err(|e| format!("could not read backtest input: {e}"))?;
    if !input.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("backtest input must be a regular file".into());
    }
    let mut body = Vec::new();
    input
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("could not read backtest input: {e}"))?;
    if body.len() as u64 > MAX_INPUT_BYTES {
        return Err("backtest input exceeds 32 MiB".into());
    }
    let input: FileRequest =
        serde_json::from_slice(&body).map_err(|e| format!("invalid backtest input: {e}"))?;
    Ok(EngineBacktestRequest {
        data: input.data,
        strategy: input.strategy.unwrap_or_default(),
        starting_cash: input.starting_cash,
        commission: input.commission,
        slippage: input.slippage,
        periods_per_year: Some(input.periods_per_year.unwrap_or_default()),
        fast: Some(input.fast.unwrap_or_default()),
        slow: Some(input.slow.unwrap_or_default()),
        weight: input.weight,
    })
}

fn report_error(mut output: impl Write, message: &str) -> i32 {
    let result = serde_json::to_writer(&mut output, &serde_json::json!({"error": message}))
        .map_err(std::io::Error::other)
        .and_then(|()| output.write_all(b"\n"));
    if result.is_ok() {
        2
    } else {
        1
    }
}

pub(crate) fn command(args: &[OsString], mut stdout: impl Write, stderr: impl Write) -> i32 {
    let [flag, path] = args else {
        return report_error(stderr, USAGE);
    };
    if flag != "--input" {
        return report_error(stderr, USAGE);
    }
    let req = match read_request(Path::new(path)) {
        Ok(req) => req,
        Err(error) => return report_error(stderr, &error),
    };
    let result = match run_engine_backtest(&req) {
        Ok(result) => result,
        Err(error) => return report_error(stderr, &format!("Strategy backtest error: {error}")),
    };
    if serde_json::to_writer(&mut stdout, &result).is_err() || stdout.write_all(b"\n").is_err() {
        return 1;
    }
    0
}
