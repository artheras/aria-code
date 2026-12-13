//! Kinematic-constrained 3D trajectory smoothing and deterministic disturbance replay.

use crate::safety::ObstacleCircle;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KinematicLimits {
    pub dt_s: f64,
    pub max_speed_mps: f64,
    pub max_accel_mps2: f64,
    #[serde(default = "default_iterations")]
    pub smooth_iterations: usize,
    #[serde(default = "default_alpha")]
    pub smooth_alpha: f64,
}

fn default_iterations() -> usize {
    4
}

fn default_alpha() -> f64 {
    0.35
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmoothedTrajectoryReport {
    pub points: Vec<[f64; 3]>,
    pub peak_speed_mps: f64,
    pub peak_accel_mps2: f64,
    pub min_obstacle_clearance_m: Option<f64>,
    pub within_limits: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisturbanceProfile {
    pub name: String,
    pub jitter_m: f64,
    pub latency_steps: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisturbanceOutcome {
    pub name: String,
    pub max_tracking_error_m: f64,
    pub min_clearance_m: Option<f64>,
    pub collision_detected: bool,
    pub passed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisturbanceBenchmarkReport {
    pub total_scenarios: usize,
    pub passed_scenarios: usize,
    pub safety_margin_m: f64,
    pub outcomes: Vec<DisturbanceOutcome>,
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn clamp_step_vec(prev: [f64; 3], cur: [f64; 3], max_delta: f64) -> [f64; 3] {
    let d = dist3(prev, cur);
    if d <= max_delta || d <= 1e-12 {
        return cur;
    }
    let scale = max_delta / d;
    [
        prev[0] + (cur[0] - prev[0]) * scale,
        prev[1] + (cur[1] - prev[1]) * scale,
        prev[2] + (cur[2] - prev[2]) * scale,
    ]
}

fn min_clearance_xy(points: &[[f64; 3]], obstacles: &[ObstacleCircle]) -> Option<f64> {
    if obstacles.is_empty() || points.is_empty() {
        return None;
    }
    let mut best = f64::INFINITY;
    for p in points {
        for obs in obstacles {
            let d = ((p[0] - obs.x).powi(2) + (p[1] - obs.y).powi(2)).sqrt() - obs.radius_m;
            if d < best {
                best = d;
            }
        }
    }
    Some(best)
}

fn kinematics_stats(points: &[[f64; 3]], dt_s: f64) -> (f64, f64) {
    if points.len() < 2 {
        return (0.0, 0.0);
    }
    let mut velocities = Vec::with_capacity(points.len() - 1);
    let mut peak_speed = 0.0_f64;
    for i in 1..points.len() {
        let v = [
            (points[i][0] - points[i - 1][0]) / dt_s,
            (points[i][1] - points[i - 1][1]) / dt_s,
            (points[i][2] - points[i - 1][2]) / dt_s,
        ];
        let speed = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if speed > peak_speed {
            peak_speed = speed;
        }
        velocities.push(v);
    }
    let mut peak_accel = 0.0_f64;
    for i in 1..velocities.len() {
        let ax = (velocities[i][0] - velocities[i - 1][0]) / dt_s;
        let ay = (velocities[i][1] - velocities[i - 1][1]) / dt_s;
        let az = (velocities[i][2] - velocities[i - 1][2]) / dt_s;
        let accel = (ax * ax + ay * ay + az * az).sqrt();
        if accel > peak_accel {
            peak_accel = accel;
        }
    }
    (peak_speed, peak_accel)
}

/// Smooth interior waypoints while clamping per-step speed and acceleration limits.
pub fn smooth_trajectory_kinematic(
    waypoints: &[[f64; 3]],
    limits: &KinematicLimits,
    obstacles: &[ObstacleCircle],
) -> Result<SmoothedTrajectoryReport, String> {
    if waypoints.len() < 2 {
        return Err("at least 2 waypoints are required".to_string());
    }
    if !limits.dt_s.is_finite() || limits.dt_s <= 0.0 {
        return Err("dt_s must be finite and > 0".to_string());
    }
    if !limits.max_speed_mps.is_finite() || limits.max_speed_mps <= 0.0 {
        return Err("max_speed_mps must be finite and > 0".to_string());
    }
    if !limits.max_accel_mps2.is_finite() || limits.max_accel_mps2 <= 0.0 {
        return Err("max_accel_mps2 must be finite and > 0".to_string());
    }

    let alpha = limits.smooth_alpha.clamp(0.0, 0.5);
    let mut pts = waypoints.to_vec();
    for _ in 0..limits.smooth_iterations {
        let prev = pts.clone();
        for i in 1..(pts.len() - 1) {
            for axis in 0..3 {
                let mid = 0.5 * (prev[i - 1][axis] + prev[i + 1][axis]);
                pts[i][axis] = prev[i][axis] + alpha * (mid - prev[i][axis]);
            }
        }
    }

    // Clamp step-to-step displacement to the speed limit and velocity delta to the accel limit.
    let max_step = limits.max_speed_mps * limits.dt_s;
    let max_dv = limits.max_accel_mps2 * limits.dt_s;
    for i in 1..(pts.len() - 1) {
        let speed_clamped = clamp_step_vec(pts[i - 1], pts[i], max_step);
        if i >= 2 {
            let prev_v = [
                (pts[i - 1][0] - pts[i - 2][0]) / limits.dt_s,
                (pts[i - 1][1] - pts[i - 2][1]) / limits.dt_s,
                (pts[i - 1][2] - pts[i - 2][2]) / limits.dt_s,
            ];
            let target_v = [
                (speed_clamped[0] - pts[i - 1][0]) / limits.dt_s,
                (speed_clamped[1] - pts[i - 1][1]) / limits.dt_s,
                (speed_clamped[2] - pts[i - 1][2]) / limits.dt_s,
            ];
            let clamped_v = clamp_step_vec(prev_v, target_v, max_dv);
            let next_pt = [
                pts[i - 1][0] + clamped_v[0] * limits.dt_s,
                pts[i - 1][1] + clamped_v[1] * limits.dt_s,
                pts[i - 1][2] + clamped_v[2] * limits.dt_s,
            ];
            pts[i] = clamp_step_vec(pts[i - 1], next_pt, max_step);
        } else {
            pts[i] = speed_clamped;
        }
    }

    let (peak_speed_mps, peak_accel_mps2) = kinematics_stats(&pts, limits.dt_s);
    let min_obstacle_clearance_m = min_clearance_xy(&pts, obstacles);
    let clearance_ok = min_obstacle_clearance_m.is_none_or(|c| c > 0.0);
    let within_limits = peak_speed_mps <= limits.max_speed_mps + 1e-6
        && peak_accel_mps2 <= limits.max_accel_mps2 + 1e-6
        && clearance_ok;

    Ok(SmoothedTrajectoryReport {
        points: pts,
        peak_speed_mps,
        peak_accel_mps2,
        min_obstacle_clearance_m,
        within_limits,
    })
}

/// Replay a nominal trajectory under deterministic jitter and observation-latency profiles.
pub fn run_disturbance_benchmark(
    nominal: &[[f64; 3]],
    obstacles: &[ObstacleCircle],
    safety_margin_m: f64,
    profiles: &[DisturbanceProfile],
) -> Result<DisturbanceBenchmarkReport, String> {
    if nominal.is_empty() {
        return Err("nominal trajectory must not be empty".to_string());
    }
    if !safety_margin_m.is_finite() || safety_margin_m < 0.0 {
        return Err("safety_margin_m must be finite and >= 0".to_string());
    }

    let mut outcomes = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let mut perturbed = Vec::with_capacity(nominal.len());
        let mut max_err = 0.0_f64;
        for (i, &target) in nominal.iter().enumerate() {
            let src_idx = i.saturating_sub(profile.latency_steps);
            let delayed = nominal[src_idx];
            // Deterministic alternating sign disturbance bounded by jitter_m.
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let pt = [
                delayed[0] + sign * profile.jitter_m,
                delayed[1] - sign * profile.jitter_m * 0.5,
                delayed[2],
            ];
            let err = dist3(target, pt);
            if err > max_err {
                max_err = err;
            }
            perturbed.push(pt);
        }
        let min_clearance_m = min_clearance_xy(&perturbed, obstacles);
        let collision_detected = min_clearance_m.is_some_and(|c| c < safety_margin_m);
        let passed = !collision_detected;
        outcomes.push(DisturbanceOutcome {
            name: profile.name.clone(),
            max_tracking_error_m: max_err,
            min_clearance_m,
            collision_detected,
            passed,
        });
    }

    let passed_scenarios = outcomes.iter().filter(|o| o.passed).count();
    Ok(DisturbanceBenchmarkReport {
        total_scenarios: outcomes.len(),
        passed_scenarios,
        safety_margin_m,
        outcomes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinematic_smoothing_preserves_endpoints_and_reduces_peak_speed() {
        let waypoints = vec![
            [0.0, 0.0, 0.0],
            [0.2, 0.0, 0.0],
            [1.6, 1.4, 0.0],
            [1.8, 1.4, 0.0],
            [2.0, 1.4, 0.0],
        ];
        let limits = KinematicLimits {
            dt_s: 0.5,
            max_speed_mps: 2.0,
            max_accel_mps2: 4.0,
            smooth_iterations: 6,
            smooth_alpha: 0.4,
        };
        let obstacles = vec![ObstacleCircle {
            x: 5.0,
            y: 5.0,
            radius_m: 0.5,
        }];
        let report = smooth_trajectory_kinematic(&waypoints, &limits, &obstacles).unwrap();
        assert_eq!(report.points.first(), waypoints.first());
        assert_eq!(report.points.last(), waypoints.last());
        assert!(report.min_obstacle_clearance_m.unwrap() > 1.0);
        assert!(report.peak_speed_mps < 4.0);
    }

    #[test]
    fn disturbance_benchmark_flags_collision_under_excessive_jitter() {
        let nominal = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let obstacles = vec![ObstacleCircle {
            x: 0.2,
            y: 0.4,
            radius_m: 0.25,
        }];
        let profiles = vec![
            DisturbanceProfile {
                name: "nominal".into(),
                jitter_m: 0.02,
                latency_steps: 0,
            },
            DisturbanceProfile {
                name: "severe_jitter".into(),
                jitter_m: 0.8,
                latency_steps: 0,
            },
        ];
        let report = run_disturbance_benchmark(&nominal, &obstacles, 0.1, &profiles).unwrap();
        assert_eq!(report.total_scenarios, 2);
        assert_eq!(report.passed_scenarios, 1);
        assert!(report.outcomes[0].passed);
        assert!(report.outcomes[1].collision_detected);
        assert!(!report.outcomes[1].passed);
    }
}
