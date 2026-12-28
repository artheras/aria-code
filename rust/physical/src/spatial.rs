//! Deterministic 3D spatial collision, reachability, planar 2-link IK, and trajectory safety checks.
//!
//! Migrated from `go/runtime/spatial_primitives.go` into `aria-physical`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpatialObject {
    pub name: String,
    #[serde(rename = "type", default = "default_object_type")]
    pub kind: String,
    pub position: [f64; 3],
    #[serde(default)]
    pub radius: f64,
    #[serde(default)]
    pub size: [f64; 3],
}

fn default_object_type() -> String {
    "sphere".into()
}

impl SpatialObject {
    fn bounding_radius(&self) -> f64 {
        let kind = self.kind.to_ascii_lowercase();
        if kind == "box" {
            (self.size[0].powi(2) + self.size[1].powi(2) + self.size[2].powi(2)).sqrt() / 2.0
        } else if kind == "sphere" && self.radius <= 0.0 {
            0.05
        } else {
            self.radius
        }
    }

    fn is_box(&self) -> bool {
        self.kind.eq_ignore_ascii_case("box")
    }

    fn half_extents(&self) -> [f64; 3] {
        [
            self.size[0].abs() / 2.0,
            self.size[1].abs() / 2.0,
            self.size[2].abs() / 2.0,
        ]
    }
}

/// Signed clearance between two axis-aligned objects (boxes and spheres).
/// Positive values indicate separation; zero means touching; negative means overlap.
fn signed_clearance(a: &SpatialObject, b: &SpatialObject) -> (f64, f64) {
    let dx = (a.position[0] - b.position[0]).abs();
    let dy = (a.position[1] - b.position[1]).abs();
    let dz = (a.position[2] - b.position[2]).abs();
    let center_dist = (dx * dx + dy * dy + dz * dz).sqrt();

    let clearance = match (a.is_box(), b.is_box()) {
        (true, true) => {
            let ha = a.half_extents();
            let hb = b.half_extents();
            let gx = dx - (ha[0] + hb[0]);
            let gy = dy - (ha[1] + hb[1]);
            let gz = dz - (ha[2] + hb[2]);
            let max_g = gx.max(gy).max(gz);
            if max_g <= 0.0 {
                max_g
            } else {
                let ox = gx.max(0.0);
                let oy = gy.max(0.0);
                let oz = gz.max(0.0);
                (ox * ox + oy * oy + oz * oz).sqrt()
            }
        }
        (true, false) | (false, true) => {
            let (bx, sp) = if a.is_box() { (a, b) } else { (b, a) };
            let h = bx.half_extents();
            let r = sp.bounding_radius();
            let ox = (dx - h[0]).max(0.0);
            let oy = (dy - h[1]).max(0.0);
            let oz = (dz - h[2]).max(0.0);
            let outside_dist = (ox * ox + oy * oy + oz * oz).sqrt();
            if outside_dist > 0.0 {
                outside_dist - r
            } else {
                // Sphere center is inside the box; return negative penetration to nearest face.
                let inside_gap = (dx - h[0]).max(dy - h[1]).max(dz - h[2]);
                inside_gap - r
            }
        }
        (false, false) => center_dist - (a.bounding_radius() + b.bounding_radius()),
    };

    (center_dist, clearance)
}

fn parse_frame_id(params: &Value) -> &str {
    params
        .get("frame_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("world")
}

fn parse_up_axis(params: &Value) -> &str {
    match params
        .get("up_axis")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("y") => "y",
        _ => "z",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpatialPairDistance {
    pub object_a: String,
    pub object_b: String,
    pub center_distance_m: f64,
    pub clearance_m: f64,
    pub is_colliding: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArmLimits {
    pub base: [f64; 3],
    pub min_radius: f64,
    pub max_radius: f64,
    pub min_z: f64,
    pub max_z: f64,
}

impl Default for ArmLimits {
    fn default() -> Self {
        Self {
            base: [0.0, 0.0, 0.0],
            min_radius: 0.15,
            max_radius: 0.85,
            min_z: -0.10,
            max_z: 1.20,
        }
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn to_f64(val: &Value) -> f64 {
    match val {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn parse_vec3(val: Option<&Value>) -> Option<[f64; 3]> {
    let arr = val?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([to_f64(&arr[0]), to_f64(&arr[1]), to_f64(&arr[2])])
}

fn parse_objects(val: Option<&Value>, prefix: &str) -> Vec<SpatialObject> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut objs = Vec::new();
    for item in arr {
        let Some(map) = item.as_object() else {
            continue;
        };
        let name = map
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{prefix}_{}", objs.len()));
        let kind = map
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("sphere")
            .trim()
            .to_ascii_lowercase();
        let position = parse_vec3(map.get("position")).unwrap_or([0.0, 0.0, 0.0]);
        let size = parse_vec3(map.get("size")).unwrap_or([0.0, 0.0, 0.0]);
        let mut radius = map.get("radius").map(to_f64).unwrap_or(0.0);
        if kind == "sphere" && radius <= 0.0 {
            radius = 0.05;
        }
        objs.push(SpatialObject {
            name,
            kind,
            position,
            radius,
            size,
        });
    }
    objs
}

/// Deterministic geometric, collision, reachability, planar IK, and trajectory checks.
pub fn solve_spatial_constraints(params: &Value) -> Result<Value, String> {
    let op = params
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("collision_check")
        .trim()
        .to_ascii_lowercase();

    match op.as_str() {
        "collision_check" | "distance_matrix" => {
            let objs = parse_objects(params.get("objects"), "obj");
            if objs.len() < 2 {
                return Err(
                    "collision_check requires at least 2 objects in 'objects' list".into(),
                );
            }
            let frame_id = parse_frame_id(params);
            let up_axis = parse_up_axis(params);
            let mut pairs = Vec::new();
            let mut colliding_pairs = Vec::new();
            let mut min_clearance = f64::MAX;
            let mut has_collision = false;

            for i in 0..objs.len() {
                for j in (i + 1)..objs.len() {
                    let a = &objs[i];
                    let b = &objs[j];
                    let (center_dist, clearance) = signed_clearance(a, b);
                    let is_colliding = clearance <= 0.0;
                    if is_colliding {
                        has_collision = true;
                        colliding_pairs.push([a.name.clone(), b.name.clone()]);
                    }
                    if clearance < min_clearance {
                        min_clearance = clearance;
                    }
                    pairs.push(SpatialPairDistance {
                        object_a: a.name.clone(),
                        object_b: b.name.clone(),
                        center_distance_m: round3(center_dist),
                        clearance_m: round3(clearance),
                        is_colliding,
                    });
                }
            }

            Ok(json!({
                "operation": op,
                "frame_id": frame_id,
                "up_axis": up_axis,
                "has_collision": has_collision,
                "min_clearance_m": round3(min_clearance),
                "collisions": colliding_pairs,
                "pairs": pairs,
            }))
        }
        "reachability_check" => {
            let target = parse_vec3(params.get("target"))
                .ok_or_else(|| "reachability_check requires 3D [x, y, z] 'target' coordinate".to_string())?;
            let mut limits = ArmLimits::default();
            if let Some(raw_limits) = params.get("arm_limits").and_then(Value::as_object) {
                if let Some(base) = parse_vec3(raw_limits.get("base")) {
                    limits.base = base;
                }
                if let Some(mr) = raw_limits.get("min_radius").map(to_f64).filter(|v| *v > 0.0) {
                    limits.min_radius = mr;
                }
                if let Some(mr) = raw_limits.get("max_radius").map(to_f64).filter(|v| *v > 0.0) {
                    limits.max_radius = mr;
                }
                if let Some(mz) = raw_limits
                    .get("min_z")
                    .map(to_f64)
                    .filter(|v| v.is_finite())
                {
                    limits.min_z = mz;
                }
                if let Some(mz) = raw_limits
                    .get("max_z")
                    .map(to_f64)
                    .filter(|v| v.is_finite())
                {
                    limits.max_z = mz;
                }
            }
            let dx = target[0] - limits.base[0];
            let dy = target[1] - limits.base[1];
            let dz = target[2] - limits.base[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            let mut violations = Vec::new();
            if dist < limits.min_radius {
                violations.push(format!(
                    "target distance {dist:.3}m is inside arm minimum singularity radius {:.3}m",
                    limits.min_radius
                ));
            }
            if dist > limits.max_radius {
                violations.push(format!(
                    "target distance {dist:.3}m exceeds maximum arm reach {:.3}m",
                    limits.max_radius
                ));
            }
            if target[2] < limits.min_z {
                violations.push(format!(
                    "target z={:.3}m is below allowable workspace lower bound {:.3}m",
                    target[2], limits.min_z
                ));
            }
            if target[2] > limits.max_z {
                violations.push(format!(
                    "target z={:.3}m exceeds allowable workspace upper bound {:.3}m",
                    target[2], limits.max_z
                ));
            }
            Ok(json!({
                "operation": "reachability_check",
                "frame_id": parse_frame_id(params),
                "up_axis": parse_up_axis(params),
                "target": target,
                "distance_to_base_m": round3(dist),
                "reachable": violations.is_empty(),
                "violations": violations,
            }))
        }
        "inverse_kinematics_2d" => {
            let arr = params
                .get("target")
                .and_then(Value::as_array)
                .filter(|a| a.len() >= 2)
                .ok_or_else(|| {
                    "inverse_kinematics_2d requires 2D [x, y] 'target' coordinate".to_string()
                })?;
            let tx = to_f64(&arr[0]);
            let ty = to_f64(&arr[1]);
            let (l1, l2) = match params.get("link_lengths").and_then(Value::as_array) {
                Some(links) if links.len() >= 2 => (to_f64(&links[0]), to_f64(&links[1])),
                _ => (0.4, 0.4),
            };
            let elbow = params
                .get("elbow")
                .and_then(Value::as_str)
                .unwrap_or("up")
                .trim()
                .to_ascii_lowercase();

            let d2 = tx * tx + ty * ty;
            let d = d2.sqrt();
            let max_reach = l1 + l2;
            let min_reach = (l1 - l2).abs();
            if d > max_reach || d < min_reach {
                return Ok(json!({
                    "operation": "inverse_kinematics_2d",
                    "target": [tx, ty],
                    "reachable": false,
                    "distance_m": round3(d),
                    "workspace_m": [min_reach, max_reach],
                    "reason": format!(
                        "target distance {d:.3}m is outside planar workspace [{min_reach:.3}, {max_reach:.3}]m"
                    ),
                }));
            }

            let cos_theta2 = ((d2 - l1 * l1 - l2 * l2) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
            let mut theta2 = cos_theta2.acos();
            if elbow == "down" {
                theta2 = -theta2;
            }
            let theta1 = ty.atan2(tx) - (l2 * theta2.sin()).atan2(l1 + l2 * theta2.cos());
            let elbow_x = l1 * theta1.cos();
            let elbow_y = l1 * theta1.sin();
            Ok(json!({
                "operation": "inverse_kinematics_2d",
                "target": [tx, ty],
                "reachable": true,
                "distance_m": round3(d),
                "theta1_rad": round3(theta1),
                "theta2_rad": round3(theta2),
                "theta1_deg": round2(theta1.to_degrees()),
                "theta2_deg": round2(theta2.to_degrees()),
                "elbow_position": [round3(elbow_x), round3(elbow_y)],
                "end_effector_pos": [round3(tx), round3(ty)],
            }))
        }
        "trajectory_check" => {
            let raw_wps = params
                .get("waypoints")
                .and_then(Value::as_array)
                .filter(|w| w.len() >= 2)
                .ok_or_else(|| {
                    "trajectory_check requires at least 2 waypoints in 'waypoints' list".to_string()
                })?;
            let waypoints: Vec<[f64; 3]> = raw_wps
                .iter()
                .filter_map(|w| parse_vec3(Some(w)))
                .collect();
            if waypoints.len() < 2 {
                return Err(
                    "trajectory_check requires valid 3D points [x, y, z] for each waypoint".into(),
                );
            }
            let objs = parse_objects(params.get("obstacles"), "obs");
            let safety_margin = params
                .get("safety_margin_m")
                .map(to_f64)
                .filter(|v| *v > 0.0)
                .unwrap_or(0.05);

            let mut total_path_length = 0.0;
            let mut min_clearance = f64::MAX;
            let mut collision_segments = Vec::new();
            let mut is_safe = true;

            for i in 0..(waypoints.len() - 1) {
                let p1 = waypoints[i];
                let p2 = waypoints[i + 1];
                let vx = p2[0] - p1[0];
                let vy = p2[1] - p1[1];
                let vz = p2[2] - p1[2];
                let seg_len = (vx * vx + vy * vy + vz * vz).sqrt();
                total_path_length += seg_len;

                for obs in &objs {
                    let t = if seg_len > 1e-6 {
                        let dot = (obs.position[0] - p1[0]) * vx
                            + (obs.position[1] - p1[1]) * vy
                            + (obs.position[2] - p1[2]) * vz;
                        (dot / (seg_len * seg_len)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let cx = p1[0] + t * vx;
                    let cy = p1[1] + t * vy;
                    let cz = p1[2] + t * vz;
                    let dist = ((obs.position[0] - cx).powi(2)
                        + (obs.position[1] - cy).powi(2)
                        + (obs.position[2] - cz).powi(2))
                    .sqrt();
                    let clearance = dist - (obs.bounding_radius() + safety_margin);
                    if clearance < min_clearance {
                        min_clearance = clearance;
                    }
                    if clearance <= 0.0 {
                        is_safe = false;
                        collision_segments.push(json!({
                            "segment_index": i,
                            "start_waypoint": p1,
                            "end_waypoint": p2,
                            "obstacle": obs.name,
                            "clearance_m": round3(clearance),
                        }));
                    }
                }
            }

            Ok(json!({
                "operation": "trajectory_check",
                "frame_id": parse_frame_id(params),
                "up_axis": parse_up_axis(params),
                "is_safe": is_safe,
                "waypoint_count": waypoints.len(),
                "path_length_m": round3(total_path_length),
                "min_clearance_m": if min_clearance == f64::MAX { 0.0 } else { round3(min_clearance) },
                "collision_segments": collision_segments,
            }))
        }
        other => Err(format!(
            "unknown operation '{other}'; supported: collision_check, distance_matrix, reachability_check, inverse_kinematics_2d, trajectory_check"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_check_detects_overlap_and_clear_pairs() {
        let out = solve_spatial_constraints(&json!({
            "operation": "collision_check",
            "objects": [
                {"name": "arm", "type": "sphere", "position": [0.0, 0.0, 0.0], "radius": 0.2},
                {"name": "box1", "type": "box", "position": [0.25, 0.0, 0.0], "size": [0.2, 0.2, 0.2]},
                {"name": "far", "type": "sphere", "position": [2.0, 0.0, 0.0], "radius": 0.1}
            ]
        }))
        .unwrap();
        assert_eq!(out["has_collision"], true);
        assert_eq!(out["collisions"], json!([["arm", "box1"]]));
    }

    #[test]
    fn reachability_and_ik_2d_solve_cleanly() {
        let reach = solve_spatial_constraints(&json!({
            "operation": "reachability_check",
            "target": [0.5, 0.2, 0.4]
        }))
        .unwrap();
        assert_eq!(reach["reachable"], true);

        let ik = solve_spatial_constraints(&json!({
            "operation": "inverse_kinematics_2d",
            "target": [0.5, 0.0],
            "link_lengths": [0.4, 0.4],
            "elbow": "up"
        }))
        .unwrap();
        assert_eq!(ik["reachable"], true);
        let t1: f64 = ik["theta1_rad"].as_f64().unwrap();
        let t2: f64 = ik["theta2_rad"].as_f64().unwrap();
        let fk_x = 0.4 * t1.cos() + 0.4 * (t1 + t2).cos();
        let fk_y = 0.4 * t1.sin() + 0.4 * (t1 + t2).sin();
        assert!((fk_x - 0.5).abs() < 0.01);
        assert!(fk_y.abs() < 0.01);
    }

    #[test]
    fn trajectory_check_flags_obstacle_segment() {
        let out = solve_spatial_constraints(&json!({
            "operation": "trajectory_check",
            "waypoints": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            "obstacles": [{"name": "pillar", "type": "sphere", "position": [0.5, 0.02, 0.0], "radius": 0.1}],
            "safety_margin_m": 0.05
        }))
        .unwrap();
        assert_eq!(out["is_safe"], false);
        assert_eq!(out["collision_segments"][0]["segment_index"], 0);
        assert_eq!(out["collision_segments"][0]["obstacle"], "pillar");
    }

    #[test]
    fn collision_check_uses_aabb_instead_of_bounding_sphere() {
        // Two thin vertical panels separated by 0.20m along X.
        // Bounding spheres would collide (each panel diagonal/2 > 0.5m),
        // but exact AABBs have a 0.16m clear gap.
        let out = solve_spatial_constraints(&json!({
            "operation": "collision_check",
            "frame_id": "base_link",
            "up_axis": "z",
            "objects": [
                {"name": "panel_a", "type": "box", "position": [0.0, 0.0, 0.0], "size": [0.04, 1.0, 1.0]},
                {"name": "panel_b", "type": "box", "position": [0.20, 0.0, 0.0], "size": [0.04, 1.0, 1.0]}
            ]
        }))
        .unwrap();
        assert_eq!(out["has_collision"], false);
        assert_eq!(out["min_clearance_m"], 0.16);
        assert_eq!(out["frame_id"], "base_link");
        assert_eq!(out["up_axis"], "z");
    }

    #[test]
    fn reachability_check_respects_explicit_zero_z_bounds() {
        let below = solve_spatial_constraints(&json!({
            "operation": "reachability_check",
            "target": [0.4, 0.0, -0.05],
            "arm_limits": {"min_z": 0.0, "max_z": 1.0}
        }))
        .unwrap();
        assert_eq!(below["reachable"], false);

        let above = solve_spatial_constraints(&json!({
            "operation": "reachability_check",
            "target": [0.4, 0.0, 0.05],
            "arm_limits": {"min_z": -0.5, "max_z": 0.0}
        }))
        .unwrap();
        assert_eq!(above["reachable"], false);
    }
}
