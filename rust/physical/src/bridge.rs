//! Lightweight ROS 2 (`rosbridge_suite` JSON) and MuJoCo state/control adapters.
//!
//! Converts external simulator / robot middleware observations into `Pose2D` and
//! `ObstacleCircle` inputs, gates commands through `safety::validate_velocity_command`,
//! and emits ready-to-publish `/cmd_vel` or MuJoCo `ctrl` payloads.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::safety::{
    validate_velocity_command, ObstacleCircle, Pose2D, SafetyEnvelope, SafetyVerdict, Twist2D,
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
    let publish_msg = json!({
        "op": "publish",
        "topic": "/cmd_vel",
        "type": "geometry_msgs/Twist",
        "msg": {
            "linear": { "x": verdict.clamped_twist.linear_mps, "y": 0.0, "z": 0.0 },
            "angular": { "x": 0.0, "y": 0.0, "z": verdict.clamped_twist.angular_rps },
        },
        "safety_allowed": verdict.allowed,
        "safety_reason": verdict.reason,
    });
    (verdict, publish_msg)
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
    let ctrl_msg = json!({
        "ctrl": [verdict.clamped_twist.linear_mps, verdict.clamped_twist.angular_rps],
        "allowed": verdict.allowed,
        "stopping_distance_m": verdict.stopping_distance_m,
        "reason": verdict.reason,
    });
    (verdict, ctrl_msg)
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
}
