//! Continuous-space kinematic safety envelope & collision-clearance watchdog.
//!
//! Designed as a deterministic safety gate between high-level planners / VLAs
//! and downstream simulation (MuJoCo / Gazebo) or hardware (ROS 2 `/cmd_vel`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pose2D {
    pub x: f64,
    pub y: f64,
    pub yaw_rad: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Twist2D {
    pub linear_mps: f64,
    pub angular_rps: f64,
}

impl Twist2D {
    pub fn zero() -> Self {
        Self {
            linear_mps: 0.0,
            angular_rps: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObstacleCircle {
    pub x: f64,
    pub y: f64,
    pub radius_m: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SafetyEnvelope {
    pub max_linear_mps: f64,
    pub max_angular_rps: f64,
    pub max_accel_mps2: f64,
    pub footprint_radius_m: f64,
    pub min_clearance_m: f64,
    pub control_dt_s: f64,
}

impl Default for SafetyEnvelope {
    fn default() -> Self {
        Self {
            max_linear_mps: 1.5,
            max_angular_rps: 1.8,
            max_accel_mps2: 2.0,
            footprint_radius_m: 0.30,
            min_clearance_m: 0.20,
            control_dt_s: 0.10,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SafetyVerdict {
    pub allowed: bool,
    pub clamped_twist: Twist2D,
    pub min_obstacle_clearance_m: Option<f64>,
    pub stopping_distance_m: f64,
    pub reason: String,
}

/// Validate and clamp a 2D velocity command against kinematic limits, braking
/// stopping distance, and circular obstacle clearance.
pub fn validate_velocity_command(
    pose: Pose2D,
    cmd: Twist2D,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
) -> SafetyVerdict {
    if !pose.x.is_finite()
        || !pose.y.is_finite()
        || !pose.yaw_rad.is_finite()
        || !cmd.linear_mps.is_finite()
        || !cmd.angular_rps.is_finite()
    {
        return SafetyVerdict {
            allowed: false,
            clamped_twist: Twist2D::zero(),
            min_obstacle_clearance_m: None,
            stopping_distance_m: 0.0,
            reason: "non-finite pose or velocity command".into(),
        };
    }

    if env.max_linear_mps <= 0.0
        || env.max_angular_rps <= 0.0
        || env.max_accel_mps2 <= 0.0
        || env.footprint_radius_m < 0.0
        || env.min_clearance_m < 0.0
        || env.control_dt_s <= 0.0
    {
        return SafetyVerdict {
            allowed: false,
            clamped_twist: Twist2D::zero(),
            min_obstacle_clearance_m: None,
            stopping_distance_m: 0.0,
            reason: "invalid safety envelope parameters".into(),
        };
    }

    let clamped = Twist2D {
        linear_mps: cmd
            .linear_mps
            .clamp(-env.max_linear_mps, env.max_linear_mps),
        angular_rps: cmd
            .angular_rps
            .clamp(-env.max_angular_rps, env.max_angular_rps),
    };

    let v = clamped.linear_mps.abs();
    let stopping_distance_m = (v * v) / (2.0 * env.max_accel_mps2) + v * env.control_dt_s;

    let next_yaw = pose.yaw_rad + clamped.angular_rps * env.control_dt_s;
    let next_x = pose.x + clamped.linear_mps * env.control_dt_s * next_yaw.cos();
    let next_y = pose.y + clamped.linear_mps * env.control_dt_s * next_yaw.sin();

    let mut min_clearance: Option<f64> = None;
    for obs in obstacles {
        if !obs.x.is_finite() || !obs.y.is_finite() || obs.radius_m < 0.0 {
            continue;
        }
        let dist_next = ((next_x - obs.x).powi(2) + (next_y - obs.y).powi(2)).sqrt();
        let clearance = dist_next - (env.footprint_radius_m + obs.radius_m);
        min_clearance = Some(match min_clearance {
            Some(cur) => cur.min(clearance),
            None => clearance,
        });
    }

    if let Some(clearance) = min_clearance {
        if clearance < env.min_clearance_m + stopping_distance_m && v > 1e-6 {
            return SafetyVerdict {
                allowed: false,
                clamped_twist: Twist2D::zero(),
                min_obstacle_clearance_m: Some(clearance),
                stopping_distance_m,
                reason: format!(
                    "obstacle clearance {clearance:.3}m below required safety margin {:.3}m",
                    env.min_clearance_m + stopping_distance_m
                ),
            };
        }
    }

    SafetyVerdict {
        allowed: true,
        clamped_twist: clamped,
        min_obstacle_clearance_m: min_clearance,
        stopping_distance_m,
        reason: "ok".into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    Autonomous,
    Teleop,
    EStop,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geofence {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl Geofence {
    pub fn contains_circle(&self, x: f64, y: f64, radius: f64) -> bool {
        x.is_finite()
            && y.is_finite()
            && radius.is_finite()
            && x - radius >= self.min_x
            && x + radius <= self.max_x
            && y - radius >= self.min_y
            && y + radius <= self.max_y
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogState {
    pub last_telemetry_ms: u64,
    pub timeout_ms: u64,
}

impl WatchdogState {
    pub fn is_stale(&self, now_ms: u64) -> bool {
        self.timeout_ms > 0 && now_ms.saturating_sub(self.last_telemetry_ms) > self.timeout_ms
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupervisorState {
    pub mode: ControlMode,
    pub geofence: Option<Geofence>,
    pub watchdog: Option<WatchdogState>,
    pub now_ms: u64,
}

/// Full supervisory safety gate combining E-Stop, telemetry watchdog, geofence, and collision margin.
pub fn validate_guarded_velocity(
    pose: Pose2D,
    cmd: Twist2D,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
    supervisor: SupervisorState,
) -> SafetyVerdict {
    if supervisor.mode == ControlMode::EStop {
        return SafetyVerdict {
            allowed: false,
            clamped_twist: Twist2D::zero(),
            min_obstacle_clearance_m: None,
            stopping_distance_m: 0.0,
            reason: "emergency stop active".into(),
        };
    }
    if let Some(wd) = supervisor.watchdog {
        if wd.is_stale(supervisor.now_ms) {
            return SafetyVerdict {
                allowed: false,
                clamped_twist: Twist2D::zero(),
                min_obstacle_clearance_m: None,
                stopping_distance_m: 0.0,
                reason: format!(
                    "telemetry watchdog expired ({}ms > {}ms)",
                    supervisor.now_ms.saturating_sub(wd.last_telemetry_ms),
                    wd.timeout_ms
                ),
            };
        }
    }
    let verdict = validate_velocity_command(pose, cmd, obstacles, env);
    if !verdict.allowed {
        return verdict;
    }
    if let Some(fence) = supervisor.geofence {
        let next_yaw = pose.yaw_rad + verdict.clamped_twist.angular_rps * env.control_dt_s;
        let next_x = pose.x + verdict.clamped_twist.linear_mps * env.control_dt_s * next_yaw.cos();
        let next_y = pose.y + verdict.clamped_twist.linear_mps * env.control_dt_s * next_yaw.sin();
        if !fence.contains_circle(next_x, next_y, env.footprint_radius_m)
            && verdict.clamped_twist.linear_mps.abs() > 1e-6
        {
            return SafetyVerdict {
                allowed: false,
                clamped_twist: Twist2D::zero(),
                min_obstacle_clearance_m: verdict.min_obstacle_clearance_m,
                stopping_distance_m: verdict.stopping_distance_m,
                reason: format!("geofence boundary exceeded at ({next_x:.2}, {next_y:.2})"),
            };
        }
    }
    verdict
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointLimit {
    pub name: String,
    pub min_rad: f64,
    pub max_rad: f64,
    pub max_vel_rps: f64,
    pub max_effort_nm: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointCommand {
    pub name: String,
    pub position_rad: f64,
    pub velocity_rps: f64,
    pub effort_nm: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointSafetyVerdict {
    pub allowed: bool,
    pub clamped: Vec<JointCommand>,
    pub reason: String,
}

/// Validate and clamp articulated joint targets against position, velocity, and torque limits.
pub fn validate_joint_commands(
    commands: &[JointCommand],
    limits: &[JointLimit],
    mode: ControlMode,
) -> JointSafetyVerdict {
    if mode == ControlMode::EStop {
        return JointSafetyVerdict {
            allowed: false,
            clamped: Vec::new(),
            reason: "emergency stop active".into(),
        };
    }
    let mut clamped = Vec::with_capacity(commands.len());
    for cmd in commands {
        if !cmd.position_rad.is_finite()
            || !cmd.velocity_rps.is_finite()
            || !cmd.effort_nm.is_finite()
        {
            return JointSafetyVerdict {
                allowed: false,
                clamped: Vec::new(),
                reason: format!("non-finite joint command for `{}`", cmd.name),
            };
        }
        let Some(lim) = limits.iter().find(|l| l.name == cmd.name) else {
            return JointSafetyVerdict {
                allowed: false,
                clamped: Vec::new(),
                reason: format!("missing safety limit for joint `{}`", cmd.name),
            };
        };
        clamped.push(JointCommand {
            name: cmd.name.clone(),
            position_rad: cmd.position_rad.clamp(lim.min_rad, lim.max_rad),
            velocity_rps: cmd
                .velocity_rps
                .clamp(-lim.max_vel_rps.abs(), lim.max_vel_rps.abs()),
            effort_nm: cmd
                .effort_nm
                .clamp(-lim.max_effort_nm.abs(), lim.max_effort_nm.abs()),
        });
    }
    JointSafetyVerdict {
        allowed: true,
        clamped,
        reason: "ok".into(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TelemetryFrame {
    pub timestamp_ms: u64,
    pub pose: Pose2D,
    pub twist: Twist2D,
    pub mode: ControlMode,
    pub min_clearance_m: Option<f64>,
    pub allowed: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct TelemetryBuffer {
    capacity: usize,
    frames: std::collections::VecDeque<TelemetryFrame>,
}

impl TelemetryBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            frames: std::collections::VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn push(&mut self, frame: TelemetryFrame) {
        if self.frames.len() >= self.capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    pub fn snapshot(&self) -> Vec<TelemetryFrame> {
        self.frames.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_velocity_to_envelope_in_open_space() {
        let pose = Pose2D {
            x: 0.0,
            y: 0.0,
            yaw_rad: 0.0,
        };
        let cmd = Twist2D {
            linear_mps: 3.5,
            angular_rps: -4.0,
        };
        let env = SafetyEnvelope::default();
        let verdict = validate_velocity_command(pose, cmd, &[], env);
        assert!(verdict.allowed);
        assert_eq!(verdict.clamped_twist.linear_mps, env.max_linear_mps);
        assert_eq!(verdict.clamped_twist.angular_rps, -env.max_angular_rps);
        assert!(verdict.stopping_distance_m > 0.0);
    }

    #[test]
    fn blocks_motion_when_obstacle_inside_stopping_margin() {
        let pose = Pose2D {
            x: 0.0,
            y: 0.0,
            yaw_rad: 0.0,
        };
        let cmd = Twist2D {
            linear_mps: 1.2,
            angular_rps: 0.0,
        };
        let obstacles = [ObstacleCircle {
            x: 0.85,
            y: 0.0,
            radius_m: 0.25,
        }];
        let verdict = validate_velocity_command(pose, cmd, &obstacles, SafetyEnvelope::default());
        assert!(!verdict.allowed);
        assert_eq!(verdict.clamped_twist, Twist2D::zero());
        assert!(verdict.reason.contains("obstacle clearance"));
    }

    #[test]
    fn rejects_non_finite_inputs() {
        let pose = Pose2D {
            x: f64::NAN,
            y: 0.0,
            yaw_rad: 0.0,
        };
        let verdict =
            validate_velocity_command(pose, Twist2D::zero(), &[], SafetyEnvelope::default());
        assert!(!verdict.allowed);
        assert!(verdict.reason.contains("non-finite"));
    }

    #[test]
    fn guarded_velocity_enforces_estop_watchdog_and_geofence() {
        let pose = Pose2D {
            x: 9.8,
            y: 0.0,
            yaw_rad: 0.0,
        };
        let cmd = Twist2D {
            linear_mps: 1.0,
            angular_rps: 0.0,
        };
        let env = SafetyEnvelope::default();
        let fence = Geofence {
            min_x: -10.0,
            max_x: 10.0,
            min_y: -10.0,
            max_y: 10.0,
        };
        let wd = WatchdogState {
            last_telemetry_ms: 1000,
            timeout_ms: 500,
        };

        let estop = validate_guarded_velocity(
            pose,
            cmd,
            &[],
            env,
            SupervisorState {
                mode: ControlMode::EStop,
                geofence: Some(fence),
                watchdog: Some(wd),
                now_ms: 1100,
            },
        );
        assert!(!estop.allowed);
        assert!(estop.reason.contains("emergency stop"));

        let stale = validate_guarded_velocity(
            pose,
            cmd,
            &[],
            env,
            SupervisorState {
                mode: ControlMode::Autonomous,
                geofence: Some(fence),
                watchdog: Some(wd),
                now_ms: 1600,
            },
        );
        assert!(!stale.allowed);
        assert!(stale.reason.contains("watchdog"));

        let out_of_fence = validate_guarded_velocity(
            pose,
            cmd,
            &[],
            env,
            SupervisorState {
                mode: ControlMode::Autonomous,
                geofence: Some(fence),
                watchdog: Some(wd),
                now_ms: 1100,
            },
        );
        assert!(!out_of_fence.allowed);
        assert!(out_of_fence.reason.contains("geofence"));
    }

    #[test]
    fn validates_joint_limits_and_telemetry_ring_buffer() {
        let limits = [JointLimit {
            name: "shoulder".into(),
            min_rad: -1.5,
            max_rad: 1.5,
            max_vel_rps: 2.0,
            max_effort_nm: 30.0,
        }];
        let res = validate_joint_commands(
            &[JointCommand {
                name: "shoulder".into(),
                position_rad: 2.2,
                velocity_rps: -3.5,
                effort_nm: 10.0,
            }],
            &limits,
            ControlMode::Autonomous,
        );
        assert!(res.allowed);
        assert_eq!(res.clamped[0].position_rad, 1.5);
        assert_eq!(res.clamped[0].velocity_rps, -2.0);

        let mut buf = TelemetryBuffer::new(2);
        for ts in [10, 20, 30] {
            buf.push(TelemetryFrame {
                timestamp_ms: ts,
                pose: Pose2D {
                    x: 0.0,
                    y: 0.0,
                    yaw_rad: 0.0,
                },
                twist: Twist2D::zero(),
                mode: ControlMode::Autonomous,
                min_clearance_m: None,
                allowed: true,
                reason: "ok".into(),
            });
        }
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].timestamp_ms, 20);
        assert_eq!(snap[1].timestamp_ms, 30);
    }
}
