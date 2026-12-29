#![allow(dead_code)]

//! Offline evaluation comparison statistics and Neumaier summation.
//!
//! Ported from `go/runtime/training/compare.go` and `go/runtime/training/sum.go`.
//! Preserves CPython `random.Random` MT19937 deterministic bootstrap draws,
//! exact binomial sign-test p-values, and Neumaier compensated summation.

use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq)]
pub struct Attempt {
    pub task_id: String,
    pub outcome: String,
    pub seconds: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub results: Vec<Attempt>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskRates {
    pub baseline: f64,
    pub candidate: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub tasks_compared: usize,
    pub baseline_pass_rate: Option<f64>,
    pub candidate_pass_rate: Option<f64>,
    pub mean_difference: f64,
    pub ci95: [f64; 2],
    pub tasks_better: usize,
    pub tasks_worse: usize,
    pub tasks_same: usize,
    pub sign_test_p: f64,
    pub improved: bool,
    pub only_in_baseline: Vec<String>,
    pub only_in_candidate: Vec<String>,
    pub unscored: BTreeMap<String, BTreeMap<String, usize>>,
    pub mean_seconds: BTreeMap<String, f64>,
    pub per_task: BTreeMap<String, TaskRates>,
}

/// Neumaier compensated summation matching CPython `math.fsum` behavior near
/// decimal-rounding boundaries.
#[derive(Debug, Clone, Copy, Default)]
pub struct AccurateSum {
    high: f64,
    low: f64,
}

impl AccurateSum {
    pub fn add(&mut self, value: f64) {
        let next = self.high + value;
        if self.high.abs() >= value.abs() {
            self.low += (self.high - next) + value;
        } else {
            self.low += (value - next) + self.high;
        }
        self.high = next;
    }

    pub fn value(self) -> f64 {
        if self.low != 0.0 && !self.low.is_infinite() && !self.low.is_nan() {
            self.high + self.low
        } else {
            self.high
        }
    }
}

fn rounded(n: f64, places: usize) -> f64 {
    format!("{n:.places$}").parse::<f64>().unwrap_or(n)
}

pub fn rates(reports: &[Report]) -> (HashMap<String, f64>, BTreeMap<String, usize>, f64) {
    let mut passed: HashMap<String, usize> = HashMap::new();
    let mut scored: HashMap<String, usize> = HashMap::new();
    let mut unscored: BTreeMap<String, usize> = BTreeMap::new();
    let mut seconds = AccurateSum::default();
    let mut attempts = 0usize;

    for report in reports {
        for r in &report.results {
            if r.outcome == "pass" || r.outcome == "fail" {
                *scored.entry(r.task_id.clone()).or_insert(0) += 1;
                if r.outcome == "pass" {
                    *passed.entry(r.task_id.clone()).or_insert(0) += 1;
                }
                seconds.add(r.seconds);
                attempts += 1;
            } else {
                *unscored.entry(r.outcome.clone()).or_insert(0) += 1;
            }
        }
    }

    let mut out_rates = HashMap::with_capacity(scored.len());
    for (id, count) in scored {
        let p = passed.get(&id).copied().unwrap_or(0);
        out_rates.insert(id, p as f64 / count as f64);
    }
    let mean = if attempts > 0 {
        seconds.value() / attempts as f64
    } else {
        0.0
    };
    (out_rates, unscored, mean)
}

/// CPython `random.Random` MT19937 integer seeding and `randbelow`/`getrandbits`
/// contract to preserve deterministic bootstrap draws.
pub struct PythonRandom {
    state: [u32; 624],
    index: usize,
}

impl PythonRandom {
    pub fn new(seed: u32) -> Self {
        let mut r = Self {
            state: [0; 624],
            index: 624,
        };
        r.state[0] = 19650218;
        for i in 1..624 {
            let previous = r.state[i - 1];
            r.state[i] = 1812433253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(i as u32);
        }
        let mut i = 1usize;
        for _ in 0..624 {
            let previous = r.state[i - 1];
            r.state[i] = (r.state[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1664525))
                .wrapping_add(seed);
            i += 1;
            if i >= 624 {
                r.state[0] = r.state[623];
                i = 1;
            }
        }
        for _ in 0..623 {
            let previous = r.state[i - 1];
            r.state[i] = (r.state[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1566083941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                r.state[0] = r.state[623];
                i = 1;
            }
        }
        r.state[0] = 0x8000_0000;
        r
    }

    pub fn word(&mut self) -> u32 {
        if self.index >= 624 {
            for i in 0..624 {
                let y = (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % 624] & 0x7fff_ffff);
                self.state[i] = self.state[(i + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    self.state[i] ^= 0x9908_b0df;
                }
            }
            self.index = 0;
        }
        let mut y = self.state[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    pub fn below(&mut self, n: usize) -> usize {
        if n <= 1 {
            return 0;
        }
        let k = usize::BITS - n.leading_zeros();
        loop {
            let value = (self.word() >> (32 - k)) as usize;
            if value < n {
                return value;
            }
        }
    }
}

pub fn bootstrap_ci(diffs: &[f64]) -> [f64; 2] {
    if diffs.is_empty() {
        return [0.0, 0.0];
    }
    let mut rng = PythonRandom::new(7);
    let mut means = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        let mut sum = AccurateSum::default();
        for _ in 0..diffs.len() {
            sum.add(diffs[rng.below(diffs.len())]);
        }
        means.push(sum.value() / diffs.len() as f64);
    }
    means.sort_by(f64::total_cmp);
    [means[250], means[9750]]
}

/// Exact two-sided binomial sign-test p-value (`2 * sum_{i=0..k} C(n, i) / 2^n`).
pub fn sign_test(better: usize, worse: usize) -> f64 {
    let n = better + worse;
    if n == 0 {
        return 1.0;
    }
    let k = better.min(worse);
    if n <= 126 {
        let mut sum: u128 = 0;
        let mut binom: u128 = 1;
        for i in 0..=k {
            sum = sum.saturating_add(binom);
            if i < k {
                binom = binom
                    .saturating_mul((n - i) as u128)
                    .checked_div((i + 1) as u128)
                    .unwrap_or(0);
            }
        }
        let denom = (1u128 << n) as f64;
        return ((sum as f64) * 2.0 / denom).min(1.0);
    }

    let mut prob = (0.5_f64).powi(n as i32);
    let mut total = prob;
    for i in 0..k {
        prob *= (n - i) as f64 / (i + 1) as f64;
        total += prob;
    }
    (2.0 * total).min(1.0)
}

pub fn compare(baseline: &[Report], candidate: &[Report]) -> Comparison {
    let (base, base_unscored, base_seconds) = rates(baseline);
    let (cand, cand_unscored, cand_seconds) = rates(candidate);

    let mut common = Vec::new();
    let mut only_base = Vec::new();
    let mut only_cand = Vec::new();

    for task in base.keys() {
        if cand.contains_key(task) {
            common.push(task.clone());
        } else {
            only_base.push(task.clone());
        }
    }
    for task in cand.keys() {
        if !base.contains_key(task) {
            only_cand.push(task.clone());
        }
    }
    common.sort();
    only_base.sort();
    only_cand.sort();

    let mut unscored = BTreeMap::new();
    unscored.insert("baseline".to_string(), base_unscored);
    unscored.insert("candidate".to_string(), cand_unscored);

    let mut mean_seconds = BTreeMap::new();
    mean_seconds.insert("baseline".to_string(), rounded(base_seconds, 1));
    mean_seconds.insert("candidate".to_string(), rounded(cand_seconds, 1));

    let mut per_task = BTreeMap::new();
    let mut diffs = Vec::with_capacity(common.len());
    let mut base_sum = AccurateSum::default();
    let mut cand_sum = AccurateSum::default();
    let mut mean_sum = AccurateSum::default();
    let mut better = 0usize;
    let mut worse = 0usize;

    for task in &common {
        let b = base[task];
        let c = cand[task];
        let diff = c - b;
        diffs.push(diff);
        mean_sum.add(diff);
        base_sum.add(b);
        cand_sum.add(c);
        if diff > 0.0 {
            better += 1;
        } else if diff < 0.0 {
            worse += 1;
        }
        per_task.insert(
            task.clone(),
            TaskRates {
                baseline: rounded(b, 3),
                candidate: rounded(c, 3),
            },
        );
    }

    let (baseline_pass_rate, candidate_pass_rate, mean_difference) = if !common.is_empty() {
        let n = common.len() as f64;
        (
            Some(rounded(base_sum.value() / n, 4)),
            Some(rounded(cand_sum.value() / n, 4)),
            rounded(mean_sum.value() / n, 4),
        )
    } else {
        (None, None, 0.0)
    };

    let interval = bootstrap_ci(&diffs);
    let improved = interval[0] > 0.0;
    let same = common.len() - better - worse;
    let sign_test_p = rounded(sign_test(better, worse), 4);

    Comparison {
        tasks_compared: common.len(),
        baseline_pass_rate,
        candidate_pass_rate,
        mean_difference,
        ci95: [rounded(interval[0], 4), rounded(interval[1], 4)],
        tasks_better: better,
        tasks_worse: worse,
        tasks_same: same,
        sign_test_p,
        improved,
        only_in_baseline: only_base,
        only_in_candidate: only_cand,
        unscored,
        mean_seconds,
        per_task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_keep_errors_out_of_scores_and_costs() {
        let baseline = vec![Report {
            results: vec![
                Attempt {
                    task_id: "one".to_string(),
                    outcome: "pass".to_string(),
                    seconds: 10.0,
                },
                Attempt {
                    task_id: "one".to_string(),
                    outcome: "error".to_string(),
                    seconds: 999.0,
                },
                Attempt {
                    task_id: "two".to_string(),
                    outcome: "fail".to_string(),
                    seconds: 20.0,
                },
            ],
        }];
        let candidate = vec![Report {
            results: vec![
                Attempt {
                    task_id: "one".to_string(),
                    outcome: "pass".to_string(),
                    seconds: 10.0,
                },
                Attempt {
                    task_id: "one".to_string(),
                    outcome: "invalid".to_string(),
                    seconds: 999.0,
                },
                Attempt {
                    task_id: "two".to_string(),
                    outcome: "pass".to_string(),
                    seconds: 20.0,
                },
            ],
        }];

        let r = compare(&baseline, &candidate);
        assert_eq!(r.tasks_compared, 2);
        assert_eq!(r.tasks_better, 1);
        assert_eq!(r.tasks_same, 1);
        assert_eq!(r.baseline_pass_rate, Some(0.5));
        assert_eq!(r.candidate_pass_rate, Some(1.0));
        assert_eq!(r.mean_seconds.get("baseline").copied(), Some(15.0));
        assert_eq!(r.unscored["baseline"].get("error").copied(), Some(1));
        assert!(!r.improved);
    }

    #[test]
    fn exact_sign_test_and_all_ties() {
        assert_eq!(sign_test(0, 0), 1.0);
        assert!((sign_test(10, 0) - 2.0 / 1024.0).abs() < 1e-12);
        assert_eq!(bootstrap_ci(&[0.0, 0.0, 0.0]), [0.0, 0.0]);
    }

    #[test]
    fn bootstrap_random_stream_matches_cpython_fixed_seed() {
        let mut r = PythonRandom::new(7);
        let expected = [1390851128u32, 4071050724, 647892279, 1695753998, 2795742288];
        for want in expected {
            assert_eq!(r.word(), want);
        }
    }
}
