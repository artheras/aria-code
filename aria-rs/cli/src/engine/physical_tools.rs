//! Physical AI, 3D mesh inspection, and HTML canvas post-write checks for native tool dispatch.
//! Mirrors `engine::quant_tools` to keep `engine::tools` focused on core workspace I/O.

use serde_json::{json, Value};
use std::path::Path;

pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "solve_spatial_constraints",
                "description": "Deterministic 3D collision, reachability, planar 2-link inverse kinematics, and trajectory safety checks for physical AI.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "operation": {
                            "type": "string",
                            "enum": ["collision_check", "distance_matrix", "reachability_check", "inverse_kinematics_2d", "trajectory_check"]
                        }
                    },
                    "required": ["operation"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_3d_asset",
                "description": "Inspect .gltf, .glb, .obj, .stl, .urdf, .mjcf, or .xml files for geometry/mesh quality (watertightness, manifold edges, area, volume) or robot link/joint metadata.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Workspace-relative path to 3D or robot asset" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "generate_primitive_mesh",
                "description": "Deterministically generate a guaranteed watertight, outward-wound .obj primitive (box or cylinder) and optionally write it to a workspace-relative path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "shape": { "type": "string", "enum": ["box", "cylinder"] },
                        "size": { "type": "array", "items": { "type": "number" }, "description": "[sx, sy, sz] dimensions in meters" },
                        "origin": { "type": "array", "items": { "type": "number" }, "description": "Optional [ox, oy, oz] min corner" },
                        "segments": { "type": "integer", "description": "Radial segments for cylinder (default 16)" },
                        "path": { "type": "string", "description": "Optional workspace-relative .obj path to write" }
                    },
                    "required": ["shape"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "smooth_trajectory",
                "description": "Smooth a 3D waypoint trajectory under kinematic speed/acceleration limits and report peak speed, peak acceleration, and obstacle clearance.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "waypoints": { "type": "array", "items": { "type": "array", "items": { "type": "number" } } },
                        "limits": {
                            "type": "object",
                            "properties": {
                                "dt_s": { "type": "number" },
                                "max_speed_mps": { "type": "number" },
                                "max_accel_mps2": { "type": "number" },
                                "smooth_iterations": { "type": "integer" },
                                "smooth_alpha": { "type": "number" }
                            },
                            "required": ["dt_s", "max_speed_mps", "max_accel_mps2"]
                        },
                        "obstacles": { "type": "array", "items": { "type": "object" } }
                    },
                    "required": ["waypoints", "limits"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "validate_velocity",
                "description": "Validate and clamp a 2D velocity command against kinematic limits, braking stopping distance, and obstacle clearance.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pose": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number" },
                                "y": { "type": "number" },
                                "yaw_rad": { "type": "number" }
                            },
                            "required": ["x", "y", "yaw_rad"]
                        },
                        "cmd": {
                            "type": "object",
                            "properties": {
                                "linear_mps": { "type": "number" },
                                "angular_rps": { "type": "number" }
                            },
                            "required": ["linear_mps", "angular_rps"]
                        },
                        "obstacles": { "type": "array", "items": { "type": "object" } },
                        "env": { "type": "object" }
                    },
                    "required": ["pose", "cmd"]
                }
            }
        }),
    ]
}

pub fn execute_solve_spatial_constraints(args: &Value) -> Result<Value, String> {
    aria_physical::spatial::solve_spatial_constraints(args)
}

pub fn execute_inspect_3d_asset(path: &Path) -> Result<Value, String> {
    aria_physical::asset_3d::inspect_3d_asset_json(path)
}

pub fn execute_generate_primitive_mesh(
    args: &Value,
    target_path: Option<&Path>,
    allow_write: bool,
) -> Result<Value, String> {
    let mut out = aria_physical::asset_3d::generate_primitive_mesh_json(args)?;
    if let Some(path) = target_path {
        if !allow_write {
            return Err("Refusing to write mesh file without --allow-write".into());
        }
        let obj = out
            .get("obj_content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent directory: {e}"))?;
        }
        std::fs::write(path, obj).map_err(|e| format!("Failed writing mesh file: {e}"))?;
        out["written"] = json!(true);
        out["path"] = json!(path.display().to_string());
    }
    Ok(out)
}

pub fn execute_smooth_trajectory(args: &Value) -> Result<Value, String> {
    let waypoints: Vec<[f64; 3]> =
        serde_json::from_value(args.get("waypoints").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| format!("invalid waypoints: {e}"))?;
    let limits: aria_physical::trajectory::KinematicLimits =
        serde_json::from_value(args.get("limits").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("invalid limits: {e}"))?;
    let obstacles: Vec<aria_physical::safety::ObstacleCircle> =
        serde_json::from_value(args.get("obstacles").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| format!("invalid obstacles: {e}"))?;
    let report =
        aria_physical::trajectory::smooth_trajectory_kinematic(&waypoints, &limits, &obstacles)?;
    serde_json::to_value(report).map_err(|e| e.to_string())
}

pub fn execute_validate_velocity(args: &Value) -> Result<Value, String> {
    let pose: aria_physical::safety::Pose2D =
        serde_json::from_value(args.get("pose").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("invalid pose: {e}"))?;
    let cmd: aria_physical::safety::Twist2D =
        serde_json::from_value(args.get("cmd").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("invalid cmd: {e}"))?;
    let obstacles: Vec<aria_physical::safety::ObstacleCircle> =
        serde_json::from_value(args.get("obstacles").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| format!("invalid obstacles: {e}"))?;
    let env: aria_physical::safety::SafetyEnvelope = match args.get("env") {
        Some(v) if !v.is_null() => {
            serde_json::from_value(v.clone()).map_err(|e| format!("invalid env: {e}"))?
        }
        _ => aria_physical::safety::SafetyEnvelope::default(),
    };
    let verdict = aria_physical::safety::validate_velocity_command(pose, cmd, &obstacles, env);
    serde_json::to_value(verdict).map_err(|e| e.to_string())
}

/// Checks single-file HTML/Canvas outputs for missing animation loops or uncalled `update*()` helpers.
pub fn check_html_canvas_sanity(content: &str) -> Vec<String> {
    let lower = content.to_ascii_lowercase();
    if !lower.contains("<canvas") {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    if (lower.contains("function draw") || lower.contains("function render"))
        && !content.contains("requestAnimationFrame(")
    {
        warnings.push(
            "Canvas defines draw/render functions but never calls requestAnimationFrame().".into(),
        );
    }
    let mut rest = content;
    while let Some(pos) = rest.find("function ") {
        let after = &rest[pos + "function ".len()..];
        let name_end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        let name = &after[..name_end];
        if name.starts_with("update") && name.len() > "update".len() {
            let needle = format!("{name}(");
            if content.matches(&needle).count() < 2 {
                warnings.push(format!(
                    "Function `{name}()` is declared but never called in the animation loop."
                ));
            }
        }
        rest = &after[name_end..];
    }
    warnings
}

/// Unified post-write validator attaching `warnings[]` plus legacy `mesh_check` /
/// `mesh_warning` / `html_warnings` / `json_warning` fields to a `write_file` tool result.
pub fn attach_post_write_asset_checks(
    rel: &str,
    content: &str,
    resolved_path: Option<&Path>,
    result: &mut Value,
) {
    let lower = rel.trim().to_ascii_lowercase();
    let mut warnings: Vec<String> = Vec::new();
    if [".obj", ".stl", ".gltf", ".glb", ".urdf", ".mjcf"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        if let Some(path) = resolved_path {
            match aria_physical::asset_3d::inspect_3d_asset_json(path) {
                Ok(info) => {
                    let is_robot_xml = lower.ends_with(".urdf") || lower.ends_with(".mjcf");
                    if !is_robot_xml {
                        let tris = info
                            .get("triangle_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let watertight = info.get("is_watertight").and_then(Value::as_bool);
                        if tris == 0 {
                            let w = "3D mesh has 0 triangles. For .obj files, faces must use 'f v1 v2 v3' with 1-based vertex indices (not 'e' or 0-based indices).".to_owned();
                            result["mesh_warning"] = json!(&w);
                            warnings.push(w);
                        } else if watertight == Some(false) {
                            let w = format!(
                                "3D mesh is not watertight (boundary_edges={}, non_manifold_edges={}). Repair winding/edges before 3D printing or volume estimation.",
                                info.get("boundary_edge_count").and_then(Value::as_u64).unwrap_or(0),
                                info.get("non_manifold_edge_count").and_then(Value::as_u64).unwrap_or(0)
                            );
                            result["mesh_warning"] = json!(&w);
                            warnings.push(w);
                        }
                    }
                    result["mesh_check"] = info;
                }
                Err(e) => {
                    let w = format!("3D/robot asset inspection failed: {e}");
                    result["mesh_warning"] = json!(&w);
                    warnings.push(w);
                }
            }
        }
    }
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        let html_w = check_html_canvas_sanity(content);
        if !html_w.is_empty() {
            warnings.extend(html_w.iter().cloned());
            result["html_warnings"] = json!(html_w);
        }
    }
    if lower.ends_with(".json") {
        if let Err(e) = serde_json::from_str::<Value>(content) {
            let w = format!("Invalid JSON syntax: {e}. Fix the JSON before finishing.");
            result["json_warning"] = json!(&w);
            warnings.push(w);
        } else if let Some(w) =
            crate::engine::permission_control::validate_written_permission_json(rel, content)
        {
            result["json_warning"] = json!(&w);
            warnings.push(w);
        }
    }
    if lower.ends_with(".py") {
        if let Some(w) = check_python_syntax(rel, content) {
            result["syntax_warning"] = json!(&w);
            warnings.push(w);
        }
    }
    if !warnings.is_empty() {
        result["warnings"] = json!(warnings);
    }
}

fn check_python_syntax(rel: &str, content: &str) -> Option<String> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let py = if cfg!(windows) { "python" } else { "python3" };
    let mut child = Command::new(py)
        .args([
            "-c",
            "import ast, sys\ntry:\n ast.parse(sys.stdin.read(), filename=sys.argv[1])\nexcept SyntaxError as e:\n print(f'{type(e).__name__} at line {e.lineno}: {e.msg}', file=sys.stderr)\n sys.exit(1)\n",
            rel,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(content.as_bytes());
    }
    let out = child.wait_with_output().ok()?;
    if out.status.success() {
        return None;
    }
    let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if detail.is_empty() {
        return Some(format!(
            "Invalid Python syntax in `{rel}`. Fix the syntax/indentation before finishing."
        ));
    }
    Some(format!(
        "Invalid Python syntax in `{rel}`: {detail}. Fix the syntax/indentation before finishing."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_html_canvas_sanity_catches_uncalled_updates_and_missing_raf() {
        let html = "<canvas id='c'></canvas><script>function draw(){ } function updateAvatar(){ } function updateWorker(){ } updateWorker();</script>";
        let warnings = check_html_canvas_sanity(html);
        assert!(warnings
            .iter()
            .any(|w| w.contains("requestAnimationFrame()")));
        assert!(warnings
            .iter()
            .any(|w| w.contains("updateAvatar()") && w.contains("never called")));
        assert!(!warnings.iter().any(|w| w.contains("updateWorker()")));
    }

    #[test]
    fn attach_post_write_asset_checks_flags_invalid_json() {
        let mut bad = json!({ "ok": true });
        attach_post_write_asset_checks("clearance.json", "{bad json}", None, &mut bad);
        assert!(bad["json_warning"]
            .as_str()
            .unwrap()
            .contains("Invalid JSON syntax"));
        assert_eq!(bad["warnings"].as_array().unwrap().len(), 1);

        let mut good = json!({ "ok": true });
        attach_post_write_asset_checks("clearance.json", r#"{"ok":true}"#, None, &mut good);
        assert!(good.get("json_warning").is_none());
        assert!(good.get("warnings").is_none());
    }

    #[test]
    fn attach_post_write_asset_checks_flags_invalid_permission_schema() {
        let mut bad = json!({ "ok": true });
        attach_post_write_asset_checks(
            ".aria/settings.json",
            r#"{"permissions":{"deny":"Bash"}}"#,
            None,
            &mut bad,
        );
        assert!(bad["json_warning"]
            .as_str()
            .unwrap()
            .contains("must be an array"));

        let mut good = json!({ "ok": true });
        attach_post_write_asset_checks(
            ".aria/settings.json",
            r#"{"permissions":{"deny":["WebFetch(http://evil*)"]}}"#,
            None,
            &mut good,
        );
        assert!(good.get("json_warning").is_none());
    }

    #[test]
    fn attach_post_write_asset_checks_flags_python_indentation_error() {
        let mut bad = json!({"ok": true});
        attach_post_write_asset_checks(
            "retry.py",
            "def retry_once(fn):\nattempts = 0\nreturn attempts\n",
            None,
            &mut bad,
        );
        assert!(bad["syntax_warning"]
            .as_str()
            .unwrap()
            .contains("IndentationError"));
        assert!(bad["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap_or("").contains("IndentationError")));

        let mut good = json!({"ok": true});
        attach_post_write_asset_checks(
            "retry.py",
            "def retry_once(fn):\n    return fn()\n",
            None,
            &mut good,
        );
        assert!(good.get("syntax_warning").is_none());
    }
}
