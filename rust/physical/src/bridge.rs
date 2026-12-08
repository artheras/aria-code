//! Lightweight ROS 2 (`rosbridge_suite` JSON) and MuJoCo state/control adapters.
//!
//! Converts external simulator / robot middleware observations into `Pose2D` and
//! `ObstacleCircle` inputs, gates commands through `safety::validate_velocity_command`,
//! and emits ready-to-publish `/cmd_vel` or MuJoCo `ctrl` payloads.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::safety::{
    validate_guarded_velocity, validate_joint_commands, validate_velocity_command, ControlMode,
    JointCommand, JointLimit, JointSafetyVerdict, ObstacleCircle, Pose2D, SafetyEnvelope,
    SafetyVerdict, SupervisorState, Twist2D,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RosOdometry {
    pub x: f64,
    pub y: f64,
    pub qz: f64,
    pub qw: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RosLaserScan {
    pub angle_min: f64,
    pub angle_increment: f64,
    pub range_min: f64,
    pub range_max: f64,
    pub ranges: Vec<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct RosTwistMsg {
    pub linear_x: f64,
    pub angular_z: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MujocoStepState {
    pub qpos_x: f64,
    pub qpos_y: f64,
    pub qpos_yaw: f64,
}

/// Convert planar quaternion `(qz, qw)` + `(x, y)` odometry into `Pose2D`.
pub fn ros_odom_to_pose(odom: &RosOdometry) -> Pose2D {
    let yaw_rad = 2.0 * odom.qz.atan2(odom.qw);
    Pose2D {
        x: odom.x,
        y: odom.y,
        yaw_rad,
    }
}

/// Project valid `sensor_msgs/LaserScan` ranges into world-frame circular obstacles.
pub fn ros_laser_scan_to_obstacles(
    pose: Pose2D,
    scan: &RosLaserScan,
    obstacle_radius_m: f64,
) -> Vec<ObstacleCircle> {
    let radius = obstacle_radius_m.max(0.01);
    let mut out = Vec::new();
    for (idx, &r) in scan.ranges.iter().enumerate() {
        if !r.is_finite() || r < scan.range_min || r > scan.range_max {
            continue;
        }
        let theta = pose.yaw_rad + scan.angle_min + (idx as f64) * scan.angle_increment;
        out.push(ObstacleCircle {
            x: pose.x + r * theta.cos(),
            y: pose.y + r * theta.sin(),
            radius_m: radius,
        });
    }
    out
}

/// Gate a ROS 2 twist command through `SafetyEnvelope` and format a `rosbridge` `/cmd_vel` publish frame.
pub fn ros_validate_cmd_vel(
    pose: Pose2D,
    twist: RosTwistMsg,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
) -> (SafetyVerdict, Value) {
    let verdict = validate_velocity_command(
        pose,
        Twist2D {
            linear_mps: twist.linear_x,
            angular_rps: twist.angular_z,
        },
        obstacles,
        env,
    );
    (verdict.clone(), format_ros_cmd_vel(&verdict))
}

/// Gate a ROS 2 twist command through full supervisory safety (`EStop`, watchdog, geofence, clearance).
pub fn ros_validate_guarded_cmd_vel(
    pose: Pose2D,
    twist: RosTwistMsg,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
    supervisor: SupervisorState,
) -> (SafetyVerdict, Value) {
    let verdict = validate_guarded_velocity(
        pose,
        Twist2D {
            linear_mps: twist.linear_x,
            angular_rps: twist.angular_z,
        },
        obstacles,
        env,
        supervisor,
    );
    (verdict.clone(), format_ros_cmd_vel(&verdict))
}

fn format_ros_cmd_vel(verdict: &SafetyVerdict) -> Value {
    json!({
        "op": "publish",
        "topic": "/cmd_vel",
        "type": "geometry_msgs/Twist",
        "msg": {
            "linear": { "x": verdict.clamped_twist.linear_mps, "y": 0.0, "z": 0.0 },
            "angular": { "x": 0.0, "y": 0.0, "z": verdict.clamped_twist.angular_rps },
        },
        "safety_allowed": verdict.allowed,
        "safety_reason": verdict.reason,
    })
}

/// Gate a MuJoCo planar base velocity command and emit bounded `ctrl` vector.
pub fn mujoco_step_safety(
    state: &MujocoStepState,
    cmd: Twist2D,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
) -> (SafetyVerdict, Value) {
    let pose = Pose2D {
        x: state.qpos_x,
        y: state.qpos_y,
        yaw_rad: state.qpos_yaw,
    };
    let verdict = validate_velocity_command(pose, cmd, obstacles, env);
    (verdict.clone(), format_mujoco_ctrl(&verdict))
}

/// Gate a MuJoCo planar base velocity command through full supervisory safety.
pub fn mujoco_step_guarded_safety(
    state: &MujocoStepState,
    cmd: Twist2D,
    obstacles: &[ObstacleCircle],
    env: SafetyEnvelope,
    supervisor: SupervisorState,
) -> (SafetyVerdict, Value) {
    let pose = Pose2D {
        x: state.qpos_x,
        y: state.qpos_y,
        yaw_rad: state.qpos_yaw,
    };
    let verdict = validate_guarded_velocity(pose, cmd, obstacles, env, supervisor);
    (verdict.clone(), format_mujoco_ctrl(&verdict))
}

fn format_mujoco_ctrl(verdict: &SafetyVerdict) -> Value {
    json!({
        "ctrl": [verdict.clamped_twist.linear_mps, verdict.clamped_twist.angular_rps],
        "allowed": verdict.allowed,
        "stopping_distance_m": verdict.stopping_distance_m,
        "reason": verdict.reason,
    })
}

/// Gate articulated MuJoCo joint commands against limits and control mode.
pub fn mujoco_validate_joints(
    commands: &[JointCommand],
    limits: &[JointLimit],
    mode: ControlMode,
) -> (JointSafetyVerdict, Value) {
    let verdict = validate_joint_commands(commands, limits, mode);
    let ctrl: Vec<f64> = verdict.clamped.iter().map(|c| c.position_rad).collect();
    let payload = json!({
        "ctrl": ctrl,
        "allowed": verdict.allowed,
        "clamped": verdict.clamped,
        "reason": verdict.reason,
    });
    (verdict, payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    #[test]
    fn converts_ros_odom_and_blocks_cmd_vel_on_close_scan() {
        let odom = RosOdometry {
            x: 1.0,
            y: 2.0,
            qz: (FRAC_PI_2 / 2.0).sin(),
            qw: (FRAC_PI_2 / 2.0).cos(),
        };
        let pose = ros_odom_to_pose(&odom);
        assert!((pose.yaw_rad - FRAC_PI_2).abs() < 1e-6);

        let scan = RosLaserScan {
            angle_min: 0.0,
            angle_increment: 0.1,
            range_min: 0.1,
            range_max: 10.0,
            ranges: vec![0.70, 5.0, f64::INFINITY],
        };
        let obstacles = ros_laser_scan_to_obstacles(pose, &scan, 0.10);
        assert_eq!(obstacles.len(), 2);

        let (verdict, msg) = ros_validate_cmd_vel(
            pose,
            RosTwistMsg {
                linear_x: 1.2,
                angular_z: 0.0,
            },
            &obstacles,
            SafetyEnvelope::default(),
        );
        assert!(!verdict.allowed);
        assert_eq!(msg["op"], "publish");
        assert_eq!(msg["topic"], "/cmd_vel");
        assert_eq!(msg["msg"]["linear"]["x"], 0.0);
    }

    #[test]
    fn mujoco_step_clamps_valid_velocity_in_clear_corridor() {
        let state = MujocoStepState {
            qpos_x: 0.0,
            qpos_y: 0.0,
            qpos_yaw: 0.0,
        };
        let (verdict, ctrl) = mujoco_step_safety(
            &state,
            Twist2D {
                linear_mps: 2.8,
                angular_rps: 0.5,
            },
            &[],
            SafetyEnvelope::default(),
        );
        assert!(verdict.allowed);
        assert_eq!(ctrl["allowed"], true);
        assert_eq!(ctrl["ctrl"][0], SafetyEnvelope::default().max_linear_mps);
    }

    #[test]
    fn guarded_ros_and_mujoco_enforce_estop_and_joint_limits() {
        use crate::safety::{Geofence, WatchdogState};

        let pose = Pose2D {
            x: 0.0,
            y: 0.0,
            yaw_rad: 0.0,
        };
        let supervisor = SupervisorState {
            mode: ControlMode::EStop,
            geofence: Some(Geofence {
                min_x: -5.0,
                max_x: 5.0,
                min_y: -5.0,
                max_y: 5.0,
            }),
            watchdog: Some(WatchdogState {
                last_telemetry_ms: 1000,
                timeout_ms: 200,
            }),
            now_ms: 1050,
        };
        let (ros_verdict, ros_msg) = ros_validate_guarded_cmd_vel(
            pose,
            RosTwistMsg {
                linear_x: 1.0,
                angular_z: 0.0,
            },
            &[],
            SafetyEnvelope::default(),
            supervisor,
        );
        assert!(!ros_verdict.allowed);
        assert_eq!(ros_msg["safety_allowed"], false);

        let state = MujocoStepState {
            qpos_x: 0.0,
            qpos_y: 0.0,
            qpos_yaw: 0.0,
        };
        let (mj_verdict, mj_ctrl) = mujoco_step_guarded_safety(
            &state,
            Twist2D {
                linear_mps: 1.0,
                angular_rps: 0.0,
            },
            &[],
            SafetyEnvelope::default(),
            SupervisorState {
                mode: ControlMode::Teleop,
                ..supervisor
            },
        );
        assert!(mj_verdict.allowed);
        assert_eq!(mj_ctrl["allowed"], true);

        let limits = vec![JointLimit {
            name: "elbow".into(),
            min_rad: -1.2,
            max_rad: 1.2,
            max_vel_rps: 2.0,
            max_effort_nm: 8.0,
        }];
        let cmds = vec![JointCommand {
            name: "elbow".into(),
            position_rad: 3.0,
            velocity_rps: 1.0,
            effort_nm: 2.0,
        }];
        let (joint_verdict, joint_ctrl) =
            mujoco_validate_joints(&cmds, &limits, ControlMode::Autonomous);
        assert!(joint_verdict.allowed);
        assert_eq!(joint_ctrl["ctrl"][0], 1.2);
    }
}
