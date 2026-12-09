//! Deterministic 3D asset inspection for `.obj`, `.stl`, `.gltf`, and `.glb` files.
//!
//! Migrated from `go/runtime/asset_3d.go` into `aria-physical`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset3DInfo {
    pub format: String,
    pub file_size_bytes: u64,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub bounding_box_min: [f64; 3],
    pub bounding_box_max: [f64; 3],
    pub dimensions: [f64; 3],
    pub center: [f64; 3],
    pub material_count: usize,
    pub texture_count: usize,
    pub animation_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
    pub summary: String,
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn update_bounds(min: &mut [f64; 3], max: &mut [f64; 3], x: f64, y: f64, z: f64) {
    min[0] = min[0].min(x);
    max[0] = max[0].max(x);
    min[1] = min[1].min(y);
    max[1] = max[1].max(y);
    min[2] = min[2].min(z);
    max[2] = max[2].max(z);
}

/// Inspect a 3D model file (`.gltf`, `.glb`, `.obj`, `.stl`) and return bounded structural metadata.
pub fn inspect_3d_asset(path: &Path) -> Result<Asset3DInfo, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();

    if !fs::metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("path is not a regular file".into());
    }
    let file = File::open(path).map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("path is not a regular file".into());
    }
    inspect_asset(&ext, meta.len(), file)
}

fn inspect_asset(ext: &str, size: u64, input: impl Read + Seek) -> Result<Asset3DInfo, String> {
    let mut info = match ext {
        ".obj" => inspect_obj(input, size)?,
        ".stl" => inspect_stl(input, size)?,
        ".gltf" => inspect_gltf(input, size)?,
        ".glb" => inspect_glb(input, size)?,
        _ => {
            return Err(format!(
                "unsupported 3D asset format '{ext}'; supported: .gltf, .glb, .obj, .stl"
            ))
        }
    };

    for i in 0..3 {
        info.dimensions[i] = round3(info.bounding_box_max[i] - info.bounding_box_min[i]);
        info.center[i] = round3((info.bounding_box_max[i] + info.bounding_box_min[i]) / 2.0);
        info.bounding_box_min[i] = round3(info.bounding_box_min[i]);
        info.bounding_box_max[i] = round3(info.bounding_box_max[i]);
    }

    if [
        &info.bounding_box_min,
        &info.bounding_box_max,
        &info.dimensions,
        &info.center,
    ]
    .into_iter()
    .flatten()
    .any(|v| !v.is_finite())
    {
        return Err("failed to inspect 3D asset: non-finite bounds".into());
    }

    let max_dim = info.dimensions[0]
        .max(info.dimensions[1])
        .max(info.dimensions[2]);
    if info.triangle_count > 150_000 {
        info.recommendations.push(format!(
            "High polygon count ({} triangles): consider decimation/LOD before interactive browser WebGL rendering.",
            info.triangle_count
        ));
    }
    if max_dim > 500.0 {
        info.recommendations.push(format!(
            "Large dimensions (max {max_dim:.2}): coordinate units appear to be millimeters; consider 0.001 scaling to meters for physics simulations."
        ));
    } else if max_dim > 0.0 && max_dim < 0.005 {
        info.recommendations.push(format!(
            "Small dimensions (max {max_dim:.4}): check if unit scaling is appropriate."
        ));
    }

    info.summary = format!(
        "{} 3D model | {} triangles | {} vertices | BoundingBox: [{:.2}, {:.2}, {:.2}]m | Size: {:.1} KB",
        info.format.trim_start_matches('.').to_ascii_uppercase(),
        info.triangle_count,
        info.vertex_count,
        info.dimensions[0],
        info.dimensions[1],
        info.dimensions[2],
        info.file_size_bytes as f64 / 1024.0
    );

    Ok(info)
}

fn new_info(format: &str, size: u64) -> Asset3DInfo {
    Asset3DInfo {
        format: format.into(),
        file_size_bytes: size,
        vertex_count: 0,
        triangle_count: 0,
        bounding_box_min: [f64::MAX, f64::MAX, f64::MAX],
        bounding_box_max: [f64::MIN, f64::MIN, f64::MIN],
        dimensions: [0.0; 3],
        center: [0.0; 3],
        material_count: 0,
        texture_count: 0,
        animation_count: 0,
        recommendations: Vec::new(),
        summary: String::new(),
    }
}

fn inspect_obj(file: impl Read, size: u64) -> Result<Asset3DInfo, String> {
    let mut info = new_info(".obj", size);
    let mut materials = BTreeSet::new();
    let mut has_vertices = false;

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.len() < 2 || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        match parts[0] {
            "v" if parts.len() >= 4 => {
                let x = parts[1].parse::<f64>().unwrap_or(0.0);
                let y = parts[2].parse::<f64>().unwrap_or(0.0);
                let z = parts[3].parse::<f64>().unwrap_or(0.0);
                info.vertex_count += 1;
                has_vertices = true;
                update_bounds(
                    &mut info.bounding_box_min,
                    &mut info.bounding_box_max,
                    x,
                    y,
                    z,
                );
            }
            "f" if parts.len() >= 4 => {
                info.triangle_count += parts.len() - 3;
            }
            "usemtl" if parts.len() > 1 => {
                materials.insert(parts[1].to_owned());
            }
            _ => {}
        }
    }

    if !has_vertices {
        info.bounding_box_min = [0.0; 3];
        info.bounding_box_max = [0.0; 3];
    }
    info.material_count = materials.len();
    Ok(info)
}

fn inspect_stl(mut file: impl Read + Seek, size: u64) -> Result<Asset3DInfo, String> {
    let mut info = new_info(".stl", size);

    let mut header = [0u8; 84];
    if file.read_exact(&mut header).is_ok() {
        let expected_tris = u32::from_le_bytes([header[80], header[81], header[82], header[83]]);
        let expected_size = 84u64 + u64::from(expected_tris) * 50;
        if expected_size == size {
            info.triangle_count = expected_tris as usize;
            info.vertex_count = info.triangle_count * 3;
            let stride = (expected_tris / 50_000).max(1);
            let mut tri_buf = [0u8; 50];
            for i in 0..expected_tris {
                if file.read_exact(&mut tri_buf).is_err() {
                    break;
                }
                if i % stride != 0 {
                    continue;
                }
                for v in 0..3 {
                    let offset = 12 + v * 12;
                    let x =
                        f32::from_le_bytes(tri_buf[offset..offset + 4].try_into().unwrap()) as f64;
                    let y = f32::from_le_bytes(tri_buf[offset + 4..offset + 8].try_into().unwrap())
                        as f64;
                    let z = f32::from_le_bytes(tri_buf[offset + 8..offset + 12].try_into().unwrap())
                        as f64;
                    update_bounds(
                        &mut info.bounding_box_min,
                        &mut info.bounding_box_max,
                        x,
                        y,
                        z,
                    );
                }
            }
            if expected_tris == 0 {
                info.bounding_box_min = [0.0; 3];
                info.bounding_box_max = [0.0; 3];
            }
            return Ok(info);
        }
    }

    let _ = file.seek(SeekFrom::Start(0));
    let mut has_vertices = false;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.starts_with("vertex") {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 4 {
                let x = parts[1].parse::<f64>().unwrap_or(0.0);
                let y = parts[2].parse::<f64>().unwrap_or(0.0);
                let z = parts[3].parse::<f64>().unwrap_or(0.0);
                info.vertex_count += 1;
                has_vertices = true;
                update_bounds(
                    &mut info.bounding_box_min,
                    &mut info.bounding_box_max,
                    x,
                    y,
                    z,
                );
            }
        } else if trimmed.starts_with("endfacet") {
            info.triangle_count += 1;
        }
    }
    if !has_vertices {
        info.bounding_box_min = [0.0; 3];
        info.bounding_box_max = [0.0; 3];
    }
    Ok(info)
}

fn inspect_gltf(mut file: impl Read, size: u64) -> Result<Asset3DInfo, String> {
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    parse_gltf_json(&data, ".gltf", size)
}

fn inspect_glb(mut file: impl Read, size: u64) -> Result<Asset3DInfo, String> {
    let mut header = [0u8; 12];
    file.read_exact(&mut header)
        .map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
    if magic != 0x4654_6C67 {
        return Err("failed to inspect 3D asset: invalid GLB magic header".into());
    }
    let mut chunk_hdr = [0u8; 8];
    file.read_exact(&mut chunk_hdr)
        .map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    let chunk_len = u32::from_le_bytes(chunk_hdr[0..4].try_into().unwrap()) as usize;
    let chunk_type = u32::from_le_bytes(chunk_hdr[4..8].try_into().unwrap());
    if chunk_type != 0x4E4F_534A {
        return Err("failed to inspect 3D asset: expected GLB chunk 0 to be JSON".into());
    }
    if chunk_len > 32 * 1024 * 1024 {
        return Err("failed to inspect 3D asset: GLB JSON chunk exceeds 32MB limit".into());
    }
    if chunk_len as u64 > size.saturating_sub(20) {
        return Err("failed to inspect 3D asset: truncated GLB JSON chunk".into());
    }
    let mut json_data = vec![0u8; chunk_len];
    file.read_exact(&mut json_data)
        .map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    parse_gltf_json(&json_data, ".glb", size)
}

#[derive(Deserialize)]
struct GltfAccessor {
    #[serde(default)]
    count: usize,
    #[serde(default)]
    min: Vec<f64>,
    #[serde(default)]
    max: Vec<f64>,
}

#[derive(Deserialize)]
struct GltfPrimitive {
    indices: Option<usize>,
    #[serde(default)]
    attributes: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
struct GltfMesh {
    #[serde(default)]
    primitives: Vec<GltfPrimitive>,
}

#[derive(Deserialize)]
struct GltfRoot {
    #[serde(default)]
    accessors: Vec<GltfAccessor>,
    #[serde(default)]
    meshes: Vec<GltfMesh>,
    #[serde(default)]
    materials: Vec<Value>,
    #[serde(default)]
    textures: Vec<Value>,
    #[serde(default)]
    animations: Vec<Value>,
}

fn parse_gltf_json(data: &[u8], format: &str, size: u64) -> Result<Asset3DInfo, String> {
    let root: GltfRoot =
        serde_json::from_slice(data).map_err(|e| format!("failed to inspect 3D asset: {e}"))?;
    let mut info = new_info(format, size);
    info.material_count = root.materials.len();
    info.texture_count = root.textures.len();
    info.animation_count = root.animations.len();

    let mut has_bounds = false;
    for acc in &root.accessors {
        if acc.min.len() >= 3 && acc.max.len() >= 3 {
            has_bounds = true;
            update_bounds(
                &mut info.bounding_box_min,
                &mut info.bounding_box_max,
                acc.min[0],
                acc.min[1],
                acc.min[2],
            );
            update_bounds(
                &mut info.bounding_box_min,
                &mut info.bounding_box_max,
                acc.max[0],
                acc.max[1],
                acc.max[2],
            );
        }
    }

    for mesh in &root.meshes {
        for prim in &mesh.primitives {
            if let Some(idx) = prim.indices {
                if let Some(acc) = root.accessors.get(idx) {
                    info.triangle_count = info
                        .triangle_count
                        .checked_add(acc.count / 3)
                        .ok_or("failed to inspect 3D asset: triangle count is too large")?;
                    continue;
                }
            }
            if let Some(&pos_idx) = prim.attributes.get("POSITION") {
                if let Some(acc) = root.accessors.get(pos_idx) {
                    info.vertex_count = info
                        .vertex_count
                        .checked_add(acc.count)
                        .ok_or("failed to inspect 3D asset: vertex count is too large")?;
                    info.triangle_count = info
                        .triangle_count
                        .checked_add(acc.count / 3)
                        .ok_or("failed to inspect 3D asset: triangle count is too large")?;
                }
            }
        }
    }

    if !has_bounds {
        info.bounding_box_min = [0.0; 3];
        info.bounding_box_max = [0.0; 3];
    }
    Ok(info)
}

// This protocol accepts the bytes provided by the host, not a path or URI.
const MAX_HOST_ASSET_BYTES: u64 = 64 * 1024 * 1024;

pub fn inspect_host_asset(
    format: &str,
    input: impl Read,
    mut output: impl Write,
) -> Result<(), String> {
    let reply = (|| {
        if !matches!(format, ".obj" | ".stl" | ".gltf" | ".glb") {
            return Err("unsupported 3D asset format".to_owned());
        }
        let mut data = Vec::new();
        input
            .take(MAX_HOST_ASSET_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|_| "could not read 3D asset bytes".to_owned())?;
        if data.len() as u64 > MAX_HOST_ASSET_BYTES {
            return Err("3D asset exceeds 64 MiB".into());
        }
        let info = inspect_asset(format, data.len() as u64, Cursor::new(data))?;
        let mut value = serde_json::to_value(info).map_err(|e| e.to_string())?;
        // Preserve the existing Go tool wire contract when there are no recommendations.
        if value.get("recommendations").is_none() {
            value["recommendations"] = Value::Null;
        }
        Ok(value)
    })();
    let envelope = match reply {
        Ok(result) => serde_json::json!({"ok": true, "result": result}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    };
    serde_json::to_writer(&mut output, &envelope).map_err(|e| e.to_string())?;
    writeln!(output).map_err(|e| e.to_string())
}

pub fn inspect_3d_asset_json(path: &Path) -> Result<Value, String> {
    let info = inspect_3d_asset(path)?;
    serde_json::to_value(info).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_obj_and_ascii_stl_and_gltf() {
        let dir = std::env::temp_dir().join(format!(
            "aria_asset_3d_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let obj_path = dir.join("cube.obj");
        fs::write(
            &obj_path,
            "usemtl metal\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n",
        )
        .unwrap();
        let obj = inspect_3d_asset(&obj_path).unwrap();
        assert_eq!(obj.vertex_count, 4);
        assert_eq!(obj.triangle_count, 2);
        assert_eq!(obj.material_count, 1);
        assert_eq!(obj.dimensions, [1.0, 1.0, 0.0]);

        let stl_path = dir.join("tri.stl");
        fs::write(
            &stl_path,
            "solid tri\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 2 0 0\nvertex 0 2 0\nendloop\nendfacet\nendsolid tri\n",
        )
        .unwrap();
        let stl = inspect_3d_asset(&stl_path).unwrap();
        assert_eq!(stl.vertex_count, 3);
        assert_eq!(stl.triangle_count, 1);
        assert_eq!(stl.dimensions, [2.0, 2.0, 0.0]);

        let gltf_path = dir.join("arm.gltf");
        fs::write(
            &gltf_path,
            serde_json::json!({
                "accessors": [
                    {"count": 3, "min": [0.0, 0.0, 0.0], "max": [0.5, 0.5, 0.5]},
                    {"count": 6}
                ],
                "meshes": [{"primitives": [{"indices": 1, "attributes": {"POSITION": 0}}]}],
                "materials": [{}],
                "textures": [{}, {}]
            })
            .to_string(),
        )
        .unwrap();
        let gltf = inspect_3d_asset(&gltf_path).unwrap();
        assert_eq!(gltf.triangle_count, 2);
        assert_eq!(gltf.material_count, 1);
        assert_eq!(gltf.texture_count, 2);
        assert_eq!(gltf.center, [0.25, 0.25, 0.25]);

        let glb_path = dir.join("bad.glb");
        let mut f = File::create(&glb_path).unwrap();
        f.write_all(b"NOPE00000000").unwrap();
        assert!(inspect_3d_asset(&glb_path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
