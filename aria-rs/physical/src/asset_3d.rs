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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degenerate_triangle_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub non_manifold_edge_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundary_edge_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_watertight: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_area_m2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_m3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub robot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joint_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joints: Option<Vec<RobotJointInfo>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RobotJointInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

const MAX_QUALITY_TRIANGLES: usize = 100_000;

fn quantize_vertex(v: [f64; 3]) -> [i64; 3] {
    [
        (v[0] * 1_000_000.0).round() as i64,
        (v[1] * 1_000_000.0).round() as i64,
        (v[2] * 1_000_000.0).round() as i64,
    ]
}

fn edge_key(a: [i64; 3], b: [i64; 3]) -> ([i64; 3], [i64; 3]) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn compute_mesh_quality(info: &mut Asset3DInfo, tris: &[[[f64; 3]; 3]]) {
    if tris.is_empty() || tris.len() > MAX_QUALITY_TRIANGLES {
        return;
    }
    let mut edges: BTreeMap<([i64; 3], [i64; 3]), usize> = BTreeMap::new();
    let mut degenerate = 0usize;
    let mut surface_area = 0.0f64;
    let mut signed_volume = 0.0f64;

    for t in tris {
        let [a, b, c] = *t;
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let area = 0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        if !area.is_finite() || area <= 1e-12 {
            degenerate += 1;
        } else {
            surface_area += area;
        }
        let v_cross = [
            b[1] * c[2] - b[2] * c[1],
            b[2] * c[0] - b[0] * c[2],
            b[0] * c[1] - b[1] * c[0],
        ];
        signed_volume += (a[0] * v_cross[0] + a[1] * v_cross[1] + a[2] * v_cross[2]) / 6.0;

        let qa = quantize_vertex(a);
        let qb = quantize_vertex(b);
        let qc = quantize_vertex(c);
        *edges.entry(edge_key(qa, qb)).or_insert(0) += 1;
        *edges.entry(edge_key(qb, qc)).or_insert(0) += 1;
        *edges.entry(edge_key(qc, qa)).or_insert(0) += 1;
    }

    let mut boundary = 0usize;
    let mut non_manifold = 0usize;
    for count in edges.values() {
        match *count {
            1 => boundary += 1,
            2 => {}
            _ => non_manifold += 1,
        }
    }
    let watertight = boundary == 0 && non_manifold == 0;
    info.degenerate_triangle_count = Some(degenerate);
    info.boundary_edge_count = Some(boundary);
    info.non_manifold_edge_count = Some(non_manifold);
    info.is_watertight = Some(watertight);
    info.surface_area_m2 = Some(round3(surface_area));
    if watertight && signed_volume.is_finite() {
        info.volume_m3 = Some(round3(signed_volume.abs()));
    }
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
        ".urdf" | ".mjcf" | ".xml" => return inspect_robot_xml(ext, input, size),
        _ => {
            return Err(format!(
                "unsupported 3D asset format '{ext}'; supported: .gltf, .glb, .obj, .stl, .urdf, .mjcf, .xml"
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
    if info.is_watertight == Some(false) {
        info.recommendations.push(format!(
            "Mesh is not watertight (boundary_edges={}, non_manifold_edges={}): repair before 3D printing or volume/inertia estimation.",
            info.boundary_edge_count.unwrap_or(0),
            info.non_manifold_edge_count.unwrap_or(0)
        ));
    }
    if let Some(deg) = info.degenerate_triangle_count.filter(|c| *c > 0) {
        info.recommendations.push(format!(
            "Mesh contains {deg} degenerate triangle(s): clean up zero-area faces."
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
        degenerate_triangle_count: None,
        non_manifold_edge_count: None,
        boundary_edge_count: None,
        is_watertight: None,
        surface_area_m2: None,
        volume_m3: None,
        robot_name: None,
        link_count: None,
        joint_count: None,
        joints: None,
        recommendations: Vec::new(),
        summary: String::new(),
    }
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let pos = tag.find(&needle)?;
    let after = tag[pos + needle.len()..].trim_start();
    let mut chars = after.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &after[quote.len_utf8()..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_owned())
}

fn inspect_robot_xml(ext: &str, file: impl Read, size: u64) -> Result<Asset3DInfo, String> {
    let mut raw = Vec::new();
    file.take(16 * 1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to inspect robot XML: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let is_urdf = text.contains("<robot");
    let is_mjcf = text.contains("<mujoco");
    if !is_urdf && !is_mjcf {
        return Err(format!(
            "unsupported XML robot description '{ext}': expected <robot> (URDF) or <mujoco> (MJCF)"
        ));
    }

    let mut info = new_info(ext, size);
    info.bounding_box_min = [0.0; 3];
    info.bounding_box_max = [0.0; 3];
    let mut robot_name: Option<String> = None;
    let mut link_count = 0usize;
    let mut joints: Vec<RobotJointInfo> = Vec::new();

    let mut cursor = text.as_ref();
    while let Some(start) = cursor.find('<') {
        let rest = &cursor[start + 1..];
        if rest.starts_with("!--") {
            cursor = rest.find("-->").map(|end| &rest[end + 3..]).unwrap_or("");
            continue;
        }
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag = rest[..end].trim();
        cursor = &rest[end + 1..];
        if tag.starts_with('/') || tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let tag_name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        match tag_name {
            "robot" => {
                if robot_name.is_none() {
                    robot_name = xml_attr(tag, "name");
                }
            }
            "mujoco" => {
                if robot_name.is_none() {
                    robot_name = xml_attr(tag, "model");
                }
            }
            "link" | "body" => {
                link_count += 1;
            }
            "joint" => {
                let name =
                    xml_attr(tag, "name").unwrap_or_else(|| format!("joint_{}", joints.len()));
                let kind = xml_attr(tag, "type");
                joints.push(RobotJointInfo { name, kind });
            }
            _ => {}
        }
    }

    let label = if is_urdf { "URDF" } else { "MJCF" };
    let display_name = robot_name.clone().unwrap_or_else(|| "unnamed".into());
    let joint_count = joints.len();
    info.robot_name = robot_name;
    info.link_count = Some(link_count);
    info.joint_count = Some(joint_count);
    info.joints = Some(joints);
    info.summary = format!(
        "{label} robot '{display_name}' | {link_count} links/bodies | {joint_count} joints | Size: {:.1} KB",
        size as f64 / 1024.0
    );
    Ok(info)
}

fn inspect_obj(file: impl Read, size: u64) -> Result<Asset3DInfo, String> {
    let mut info = new_info(".obj", size);
    let mut materials = BTreeSet::new();
    let mut has_vertices = false;
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut tris: Vec<[[f64; 3]; 3]> = Vec::new();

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
                verts.push([x, y, z]);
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
                if tris.len() <= MAX_QUALITY_TRIANGLES {
                    let face_idx: Vec<usize> = parts[1..]
                        .iter()
                        .filter_map(|tok| {
                            let raw = tok.split('/').next()?;
                            let idx = raw.parse::<isize>().ok()?;
                            if idx > 0 {
                                Some((idx - 1) as usize)
                            } else if idx < 0 {
                                verts.len().checked_add_signed(idx)
                            } else {
                                None
                            }
                        })
                        .filter(|&i| i < verts.len())
                        .collect();
                    if face_idx.len() >= 3 {
                        for k in 1..(face_idx.len() - 1) {
                            tris.push([
                                verts[face_idx[0]],
                                verts[face_idx[k]],
                                verts[face_idx[k + 1]],
                            ]);
                        }
                    }
                }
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
    compute_mesh_quality(&mut info, &tris);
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
            let collect_quality = (expected_tris as usize) <= MAX_QUALITY_TRIANGLES;
            let mut tris = Vec::new();
            let mut tri_buf = [0u8; 50];
            for i in 0..expected_tris {
                if file.read_exact(&mut tri_buf).is_err() {
                    break;
                }
                if !collect_quality && i % stride != 0 {
                    continue;
                }
                let mut tri = [[0.0f64; 3]; 3];
                for (v, slot) in tri.iter_mut().enumerate() {
                    let offset = 12 + v * 12;
                    let x =
                        f32::from_le_bytes(tri_buf[offset..offset + 4].try_into().unwrap()) as f64;
                    let y = f32::from_le_bytes(tri_buf[offset + 4..offset + 8].try_into().unwrap())
                        as f64;
                    let z = f32::from_le_bytes(tri_buf[offset + 8..offset + 12].try_into().unwrap())
                        as f64;
                    *slot = [x, y, z];
                    if i % stride == 0 {
                        update_bounds(
                            &mut info.bounding_box_min,
                            &mut info.bounding_box_max,
                            x,
                            y,
                            z,
                        );
                    }
                }
                if collect_quality {
                    tris.push(tri);
                }
            }
            if expected_tris == 0 {
                info.bounding_box_min = [0.0; 3];
                info.bounding_box_max = [0.0; 3];
            } else {
                compute_mesh_quality(&mut info, &tris);
            }
            return Ok(info);
        }
    }

    let _ = file.seek(SeekFrom::Start(0));
    let mut has_vertices = false;
    let mut cur_tri = [[0.0f64; 3]; 3];
    let mut cur_idx = 0usize;
    let mut tris = Vec::new();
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
                if cur_idx < 3 {
                    cur_tri[cur_idx] = [x, y, z];
                    cur_idx += 1;
                }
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
            if cur_idx == 3 && tris.len() <= MAX_QUALITY_TRIANGLES {
                tris.push(cur_tri);
            }
            cur_idx = 0;
        }
    }
    if !has_vertices {
        info.bounding_box_min = [0.0; 3];
        info.bounding_box_max = [0.0; 3];
    } else {
        compute_mesh_quality(&mut info, &tris);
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

fn parse_vec3_default(val: Option<&Value>, default: [f64; 3]) -> Result<[f64; 3], String> {
    let Some(v) = val else {
        return Ok(default);
    };
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| "expected 3-element numeric array".to_owned())?;
    let mut out = [0.0; 3];
    for (i, item) in arr.iter().enumerate() {
        let n = item
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "array entries must be finite numbers".to_owned())?;
        out[i] = n;
    }
    Ok(out)
}

/// Generate a guaranteed watertight, outward-wound `.obj` primitive (`box` or `cylinder`).
pub fn generate_primitive_obj(
    shape: &str,
    size_xyz: [f64; 3],
    origin: [f64; 3],
    segments: usize,
) -> Result<(String, Asset3DInfo), String> {
    let [sx, sy, sz] = size_xyz;
    if sx <= 0.0 || sy <= 0.0 || sz <= 0.0 {
        return Err("size dimensions must all be > 0".into());
    }
    let [ox, oy, oz] = origin;
    let obj = match shape.trim().to_ascii_lowercase().as_str() {
        "box" | "cube" => {
            let verts = [
                [ox, oy, oz],
                [ox + sx, oy, oz],
                [ox + sx, oy + sy, oz],
                [ox, oy + sy, oz],
                [ox, oy, oz + sz],
                [ox + sx, oy, oz + sz],
                [ox + sx, oy + sy, oz + sz],
                [ox, oy + sy, oz + sz],
            ];
            let faces = [
                [1, 3, 2],
                [1, 4, 3],
                [5, 6, 7],
                [5, 7, 8],
                [1, 2, 6],
                [1, 6, 5],
                [2, 3, 7],
                [2, 7, 6],
                [3, 4, 8],
                [3, 8, 7],
                [4, 1, 5],
                [4, 5, 8],
            ];
            let mut out = String::from("# Generated watertight box OBJ\n");
            for v in verts {
                out.push_str(&format!("v {:.6} {:.6} {:.6}\n", v[0], v[1], v[2]));
            }
            for f in faces {
                out.push_str(&format!("f {} {} {}\n", f[0], f[1], f[2]));
            }
            out
        }
        "cylinder" => {
            let segs = segments.clamp(6, 128);
            let rx = sx / 2.0;
            let ry = sy / 2.0;
            let cx = ox + rx;
            let cy = oy + ry;
            let mut out = String::from("# Generated watertight cylinder OBJ\n");
            // 1: bottom center, 2: top center
            out.push_str(&format!("v {:.6} {:.6} {:.6}\n", cx, cy, oz));
            out.push_str(&format!("v {:.6} {:.6} {:.6}\n", cx, cy, oz + sz));
            // bottom ring: 3..=2+segs, top ring: 3+segs..=2+2*segs
            for i in 0..segs {
                let a = std::f64::consts::TAU * (i as f64) / (segs as f64);
                out.push_str(&format!(
                    "v {:.6} {:.6} {:.6}\n",
                    cx + rx * a.cos(),
                    cy + ry * a.sin(),
                    oz
                ));
            }
            for i in 0..segs {
                let a = std::f64::consts::TAU * (i as f64) / (segs as f64);
                out.push_str(&format!(
                    "v {:.6} {:.6} {:.6}\n",
                    cx + rx * a.cos(),
                    cy + ry * a.sin(),
                    oz + sz
                ));
            }
            for i in 0..segs {
                let next = (i + 1) % segs;
                let b0 = 3 + i;
                let b1 = 3 + next;
                let t0 = 3 + segs + i;
                let t1 = 3 + segs + next;
                // Bottom cap (outward -Z)
                out.push_str(&format!("f 1 {b1} {b0}\n"));
                // Top cap (outward +Z)
                out.push_str(&format!("f 2 {t0} {t1}\n"));
                // Side quad
                out.push_str(&format!("f {b0} {b1} {t1}\n"));
                out.push_str(&format!("f {b0} {t1} {t0}\n"));
            }
            out
        }
        other => {
            return Err(format!(
                "unsupported primitive shape '{other}'; supported: box, cylinder"
            ))
        }
    };
    let info = inspect_asset(".obj", obj.len() as u64, Cursor::new(obj.as_bytes()))?;
    Ok((obj, info))
}

/// JSON entrypoint for generating a deterministic watertight primitive OBJ mesh.
pub fn generate_primitive_mesh_json(params: &Value) -> Result<Value, String> {
    let shape = params.get("shape").and_then(Value::as_str).unwrap_or("box");
    let size = parse_vec3_default(params.get("size"), [1.0, 1.0, 1.0])?;
    let origin = parse_vec3_default(params.get("origin"), [0.0, 0.0, 0.0])?;
    let segments = params.get("segments").and_then(Value::as_u64).unwrap_or(16) as usize;
    let (obj, info) = generate_primitive_obj(shape, size, origin, segments)?;
    Ok(serde_json::json!({
        "shape": shape,
        "obj_content": obj,
        "mesh_check": info,
    }))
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
        assert_eq!(stl.is_watertight, Some(false));
        assert_eq!(stl.boundary_edge_count, Some(3));
        assert_eq!(stl.surface_area_m2, Some(2.0));

        // Closed unit cube OBJ: watertight, area 6, volume 1
        let cube_path = dir.join("closed_cube.obj");
        fs::write(
            &cube_path,
            "\
v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0
v 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1
f 1 3 2\nf 1 4 3
f 5 6 7\nf 5 7 8
f 1 2 6\nf 1 6 5
f 2 3 7\nf 2 7 6
f 3 4 8\nf 3 8 7
f 4 1 5\nf 4 5 8
",
        )
        .unwrap();
        let cube = inspect_3d_asset(&cube_path).unwrap();
        assert_eq!(cube.triangle_count, 12);
        assert_eq!(cube.is_watertight, Some(true));
        assert_eq!(cube.non_manifold_edge_count, Some(0));
        assert_eq!(cube.boundary_edge_count, Some(0));
        assert_eq!(cube.surface_area_m2, Some(6.0));
        assert_eq!(cube.volume_m3, Some(1.0));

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

        let urdf_path = dir.join("arm.urdf");
        fs::write(
            &urdf_path,
            r#"<?xml version="1.0"?>
<robot name="aria_arm">
  <link name="base_link"/>
  <link name="link_1"/>
  <link name="link_2"/>
  <joint name="shoulder" type="revolute"/>
  <joint name="elbow" type="revolute"/>
</robot>"#,
        )
        .unwrap();
        let urdf = inspect_3d_asset(&urdf_path).unwrap();
        assert_eq!(urdf.robot_name.as_deref(), Some("aria_arm"));
        assert_eq!(urdf.link_count, Some(3));
        assert_eq!(urdf.joint_count, Some(2));
        assert_eq!(urdf.joints.as_ref().unwrap()[0].name, "shoulder");
        assert_eq!(
            urdf.joints.as_ref().unwrap()[0].kind.as_deref(),
            Some("revolute")
        );

        let mjcf_path = dir.join("bot.mjcf");
        fs::write(
            &mjcf_path,
            r#"<mujoco model="mini_bot"><worldbody><body name="torso"><joint name="hip" type="hinge"/></body></worldbody></mujoco>"#,
        )
        .unwrap();
        let mjcf = inspect_3d_asset(&mjcf_path).unwrap();
        assert_eq!(mjcf.robot_name.as_deref(), Some("mini_bot"));
        assert_eq!(mjcf.link_count, Some(1));
        assert_eq!(mjcf.joint_count, Some(1));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generates_watertight_box_and_cylinder_primitives() {
        let (box_obj, box_info) =
            generate_primitive_obj("box", [1.0, 1.0, 1.0], [0.0, 0.0, 0.0], 16).unwrap();
        assert!(box_obj.contains("f 1 3 2"));
        assert_eq!(box_info.triangle_count, 12);
        assert_eq!(box_info.is_watertight, Some(true));
        assert_eq!(box_info.non_manifold_edge_count, Some(0));
        assert_eq!(box_info.surface_area_m2, Some(6.0));
        assert_eq!(box_info.volume_m3, Some(1.0));

        let (_cyl_obj, cyl_info) =
            generate_primitive_obj("cylinder", [2.0, 2.0, 1.0], [0.0, 0.0, 0.0], 24).unwrap();
        assert_eq!(cyl_info.is_watertight, Some(true));
        assert_eq!(cyl_info.non_manifold_edge_count, Some(0));
        assert_eq!(cyl_info.boundary_edge_count, Some(0));
        assert!(cyl_info.volume_m3.unwrap() > 3.0 && cyl_info.volume_m3.unwrap() < 3.2);
    }
}
