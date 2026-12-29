#![allow(dead_code)]

//! Five-field Vixie cron expression parser and matcher.
//!
//! Ported from `go/runtime/cron.go`. Supports `*`, `?`, `n`, `a-b`, `*/s`,
//! `a-b/s`, comma lists, month/weekday names, and `7` for Sunday. When both
//! day-of-month and day-of-week are restricted, a date matches either (Vixie
//! cron semantics).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSpec {
    pub minute: [bool; 64],
    pub hour: [bool; 64],
    pub dom: [bool; 64],
    pub month: [bool; 64],
    pub dow: [bool; 64],
    pub dom_any: bool,
    pub dow_any: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CronDateTime {
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
    /// Sunday = 0 .. Saturday = 6.
    pub weekday: u8,
}

impl CronSpec {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "cron needs five fields (minute hour day month weekday), got {expr:?}"
            ));
        }
        let mut spec = Self {
            minute: [false; 64],
            hour: [false; 64],
            dom: [false; 64],
            month: [false; 64],
            dow: [false; 64],
            dom_any: fields[2] == "*" || fields[2] == "?",
            dow_any: fields[4] == "*" || fields[4] == "?",
        };

        parse_field(
            &fields[0].to_ascii_lowercase(),
            0,
            59,
            None,
            &mut spec.minute,
        )
        .map_err(|e| format!("cron field 1 ({:?}): {e}", fields[0]))?;
        parse_field(&fields[1].to_ascii_lowercase(), 0, 23, None, &mut spec.hour)
            .map_err(|e| format!("cron field 2 ({:?}): {e}", fields[1]))?;
        parse_field(&fields[2].to_ascii_lowercase(), 1, 31, None, &mut spec.dom)
            .map_err(|e| format!("cron field 3 ({:?}): {e}", fields[2]))?;
        parse_field(
            &fields[3].to_ascii_lowercase(),
            1,
            12,
            Some(month_name),
            &mut spec.month,
        )
        .map_err(|e| format!("cron field 4 ({:?}): {e}", fields[3]))?;
        parse_field(
            &fields[4].to_ascii_lowercase(),
            0,
            7,
            Some(dow_name),
            &mut spec.dow,
        )
        .map_err(|e| format!("cron field 5 ({:?}): {e}", fields[4]))?;

        if spec.dow[7] {
            spec.dow[0] = true;
        }
        Ok(spec)
    }

    pub fn matches(&self, dt: CronDateTime) -> bool {
        let m = dt.minute as usize;
        let h = dt.hour as usize;
        let d = dt.day as usize;
        let mo = dt.month as usize;
        let wd = dt.weekday as usize;
        if m >= 64 || h >= 64 || d >= 64 || mo >= 64 || wd >= 64 {
            return false;
        }
        if !self.minute[m] || !self.hour[h] || !self.month[mo] {
            return false;
        }
        let dom_ok = self.dom[d];
        let dow_ok = self.dow[wd];
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (false, false) => dom_ok || dow_ok,
        }
    }
}

fn month_name(s: &str) -> Option<usize> {
    match s {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn dow_name(s: &str) -> Option<usize> {
    match s {
        "sun" => Some(0),
        "mon" => Some(1),
        "tue" => Some(2),
        "wed" => Some(3),
        "thu" => Some(4),
        "fri" => Some(5),
        "sat" => Some(6),
        _ => None,
    }
}

fn cron_value(text: &str, names: Option<fn(&str) -> Option<usize>>) -> Result<usize, String> {
    if let Some(lookup) = names {
        if let Some(v) = lookup(text) {
            return Ok(v);
        }
    }
    text.parse::<usize>()
        .map_err(|_| format!("bad value {text:?}"))
}

fn parse_field(
    field: &str,
    lo: usize,
    hi: usize,
    names: Option<fn(&str) -> Option<usize>>,
    out: &mut [bool; 64],
) -> Result<(), String> {
    for part in field.split(',') {
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                let n = rhs
                    .parse::<usize>()
                    .map_err(|_| format!("bad step {rhs:?}"))?;
                if n < 1 {
                    return Err(format!("bad step {rhs:?}"));
                }
                (lhs, Some(n))
            }
            None => (part, None),
        };

        let (start, end) = if range_part == "*" || range_part == "?" {
            (lo, hi)
        } else if let Some((a, b)) = range_part.split_once('-') {
            (cron_value(a, names)?, cron_value(b, names)?)
        } else {
            let v = cron_value(range_part, names)?;
            (v, if step.is_some() { hi } else { v })
        };

        if start < lo || end > hi || start > end {
            return Err(format!("{start}-{end} is outside {lo}-{hi}"));
        }
        let step_val = step.unwrap_or(1);
        let mut v = start;
        while v <= end {
            out[v] = true;
            v += step_val;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps_ranges_and_names() {
        let spec = CronSpec::parse("*/15 9-17 * jan-mar mon-fri").expect("valid cron");
        assert!(spec.matches(CronDateTime {
            minute: 30,
            hour: 10,
            day: 12,
            month: 2,
            weekday: 3,
        }));
        assert!(!spec.matches(CronDateTime {
            minute: 30,
            hour: 10,
            day: 12,
            month: 2,
            weekday: 0, // Sunday
        }));
    }

    #[test]
    fn supports_sunday_7_and_vixie_or_semantics() {
        let spec = CronSpec::parse("0 8 15 * 7").expect("valid cron");
        // Matches 15th even on Wednesday
        assert!(spec.matches(CronDateTime {
            minute: 0,
            hour: 8,
            day: 15,
            month: 6,
            weekday: 3,
        }));
        // Matches Sunday even on 10th
        assert!(spec.matches(CronDateTime {
            minute: 0,
            hour: 8,
            day: 10,
            month: 6,
            weekday: 0,
        }));
    }

    #[test]
    fn rejects_invalid_expressions() {
        assert!(CronSpec::parse("* * *").is_err());
        assert!(CronSpec::parse("60 * * * *").is_err());
        assert!(CronSpec::parse("*/0 * * * *").is_err());
    }
}
