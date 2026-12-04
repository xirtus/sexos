// SPDX-License-Identifier: GPL-3.0-only
//! Zero-external-crate glTF 2.0 (`.gltf` / `.glb`) Mesh & Material Interchange
//! for Polyamour.
//!
//! Implements the Khronos glTF 2.0 binary container (`.glb`) specification:
//! - 12-byte little-endian header: magic `0x46546C67` (`"glTF"`), version `2`,
//!   total byte length.
//! - Chunk 0 (`0x4E4F534A` / `"JSON"`): UTF-8 glTF 2.0 scene JSON padded to
//!   4-byte alignment with `0x20` (ASCII space).
//! - Chunk 1 (`0x004E4942` / `"BIN\0"`): little-endian binary buffer padded to
//!   4-byte alignment with `0x00`.
//! - Exports and imports indexed triangle meshes (`POSITION`, `NORMAL`,
//!   `INDICES`) and `pbrMetallicRoughness` materials (`baseColorFactor`,
//!   `metallicFactor`, `roughnessFactor`, `emissiveFactor`) for direct
//!   Blender and Three.js interoperability.

use std::fmt;

use crate::pbr::PbrMaterial;

/// glTF 2.0 binary magic `"glTF"` (`0x46546C67` little-endian).
pub const GLB_MAGIC: u32 = 0x4654_6C67;
/// glTF 2.0 binary container version.
pub const GLB_VERSION: u32 = 2;
/// GLB JSON chunk type `"JSON"` (`0x4E4F534A` little-endian).
pub const CHUNK_TYPE_JSON: u32 = 0x4E4F_534A;
/// GLB BIN chunk type `"BIN\0"` (`0x004E4942` little-endian).
pub const CHUNK_TYPE_BIN: u32 = 0x004E_4942;

/// glTF accessor component types.
pub const COMPONENT_TYPE_UNSIGNED_BYTE: u32 = 5121;
pub const COMPONENT_TYPE_UNSIGNED_SHORT: u32 = 5123;
pub const COMPONENT_TYPE_UNSIGNED_INT: u32 = 5125;
pub const COMPONENT_TYPE_FLOAT: u32 = 5126;

/// glTF bufferView targets.
pub const TARGET_ARRAY_BUFFER: u32 = 34962;
pub const TARGET_ELEMENT_ARRAY_BUFFER: u32 = 34963;

/// glTF primitive mode `TRIANGLES`.
pub const PRIMITIVE_MODE_TRIANGLES: u32 = 4;

/// Errors returned by `.glb` / `.gltf` import and export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GltfError {
    TruncatedHeader,
    InvalidMagic(u32),
    UnsupportedVersion(u32),
    InvalidLength { declared: usize, actual: usize },
    MissingJsonChunk,
    TruncatedChunk,
    InvalidUtf8,
    JsonParse(String),
    InvalidSchema(String),
    OutOfBounds(String),
    UnsupportedComponentType(u32),
}

impl fmt::Display for GltfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => write!(f, "GLB header truncated (< 12 bytes)"),
            Self::InvalidMagic(m) => write!(f, "invalid GLB magic: 0x{m:08X}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported GLB version: {v}"),
            Self::InvalidLength { declared, actual } => {
                write!(f, "GLB length mismatch: declared {declared}, actual {actual}")
            }
            Self::MissingJsonChunk => write!(f, "GLB missing required JSON chunk"),
            Self::TruncatedChunk => write!(f, "GLB chunk truncated"),
            Self::InvalidUtf8 => write!(f, "GLB JSON chunk is not valid UTF-8"),
            Self::JsonParse(msg) => write!(f, "glTF JSON parse error: {msg}"),
            Self::InvalidSchema(msg) => write!(f, "glTF schema error: {msg}"),
            Self::OutOfBounds(msg) => write!(f, "glTF buffer out of bounds: {msg}"),
            Self::UnsupportedComponentType(ct) => {
                write!(f, "unsupported glTF componentType: {ct}")
            }
        }
    }
}

impl std::error::Error for GltfError {}

/// glTF 2.0 `pbrMetallicRoughness` material definition.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfMaterial {
    pub name: String,
    /// Linear RGBA base color factor (default `[1, 1, 1, 1]`).
    pub base_color: [f32; 4],
    /// Metallic factor in `[0, 1]` (default `1.0` per glTF spec, `0.0` for dielectric).
    pub metallic: f32,
    /// Roughness factor in `[0, 1]` (default `1.0`).
    pub roughness: f32,
    /// Linear RGB emissive factor (default `[0, 0, 0]`).
    pub emissive: [f32; 3],
}

impl Default for GltfMaterial {
    fn default() -> Self {
        Self {
            name: String::from("Material"),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0, 0.0, 0.0],
        }
    }
}

impl GltfMaterial {
    /// Convert from Polyamour's [`PbrMaterial`].
    pub fn from_pbr(name: impl Into<String>, mat: &PbrMaterial) -> Self {
        Self {
            name: name.into(),
            base_color: [mat.base_color[0], mat.base_color[1], mat.base_color[2], 1.0],
            metallic: mat.metallic,
            roughness: mat.roughness,
            emissive: mat.emissive,
        }
    }

    /// Convert into Polyamour's [`PbrMaterial`] (with `ao = 1.0`).
    pub fn to_pbr(&self) -> PbrMaterial {
        PbrMaterial {
            base_color: [self.base_color[0], self.base_color[1], self.base_color[2]],
            metallic: self.metallic,
            roughness: self.roughness,
            emissive: self.emissive,
            ao: 1.0,
        }
    }
}

/// Indexed triangle mesh for glTF 2.0 interchange.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfMesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub material_index: Option<usize>,
}

/// Self-contained glTF 2.0 scene document (meshes + PBR materials).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfDocument {
    pub meshes: Vec<GltfMesh>,
    pub materials: Vec<GltfMaterial>,
}

// ---------------------------------------------------------------------------
// GLB Export (Writer)
// ---------------------------------------------------------------------------

struct BufferViewDesc {
    byte_offset: usize,
    byte_length: usize,
    target: u32,
}

struct AccessorDesc {
    buffer_view: usize,
    component_type: u32,
    count: usize,
    accessor_type: &'static str,
    min_max: Option<([f32; 3], [f32; 3])>,
}

struct MeshPrimDesc {
    name: String,
    pos_accessor: usize,
    norm_accessor: Option<usize>,
    idx_accessor: Option<usize>,
    material: Option<usize>,
}

/// Export a [`GltfDocument`] into a spec-compliant glTF 2.0 `.glb` binary buffer.
pub fn export_glb(doc: &GltfDocument) -> Result<Vec<u8>, GltfError> {
    let mut bin = Vec::<u8>::new();
    let mut buffer_views = Vec::<BufferViewDesc>::new();
    let mut accessors = Vec::<AccessorDesc>::new();
    let mut mesh_prims = Vec::<MeshPrimDesc>::new();

    for mesh in &doc.meshes {
        if !mesh.normals.is_empty() && mesh.normals.len() != mesh.positions.len() {
            return Err(GltfError::InvalidSchema(format!(
                "mesh '{}' normals len ({}) != positions len ({})",
                mesh.name,
                mesh.normals.len(),
                mesh.positions.len()
            )));
        }

        // POSITION bufferView + accessor (with required min/max bounds).
        align_vec4(&mut bin, 0x00);
        let pos_offset = bin.len();
        let mut min_v = [f32::INFINITY; 3];
        let mut max_v = [f32::NEG_INFINITY; 3];
        for p in &mesh.positions {
            for i in 0..3 {
                if p[i] < min_v[i] {
                    min_v[i] = p[i];
                }
                if p[i] > max_v[i] {
                    max_v[i] = p[i];
                }
                bin.extend_from_slice(&p[i].to_le_bytes());
            }
        }
        let pos_len = bin.len() - pos_offset;
        let pos_bv = buffer_views.len();
        buffer_views.push(BufferViewDesc {
            byte_offset: pos_offset,
            byte_length: pos_len,
            target: TARGET_ARRAY_BUFFER,
        });
        let pos_acc = accessors.len();
        accessors.push(AccessorDesc {
            buffer_view: pos_bv,
            component_type: COMPONENT_TYPE_FLOAT,
            count: mesh.positions.len(),
            accessor_type: "VEC3",
            min_max: if mesh.positions.is_empty() {
                None
            } else {
                Some((min_v, max_v))
            },
        });

        // Optional NORMAL bufferView + accessor.
        let norm_acc = if !mesh.normals.is_empty() {
            align_vec4(&mut bin, 0x00);
            let norm_offset = bin.len();
            for n in &mesh.normals {
                for c in n {
                    bin.extend_from_slice(&c.to_le_bytes());
                }
            }
            let norm_len = bin.len() - norm_offset;
            let norm_bv = buffer_views.len();
            buffer_views.push(BufferViewDesc {
                byte_offset: norm_offset,
                byte_length: norm_len,
                target: TARGET_ARRAY_BUFFER,
            });
            let acc = accessors.len();
            accessors.push(AccessorDesc {
                buffer_view: norm_bv,
                component_type: COMPONENT_TYPE_FLOAT,
                count: mesh.normals.len(),
                accessor_type: "VEC3",
                min_max: None,
            });
            Some(acc)
        } else {
            None
        };

        // Optional INDICES bufferView + accessor (UNSIGNED_INT).
        let idx_acc = if !mesh.indices.is_empty() {
            align_vec4(&mut bin, 0x00);
            let idx_offset = bin.len();
            for &idx in &mesh.indices {
                bin.extend_from_slice(&idx.to_le_bytes());
            }
            let idx_len = bin.len() - idx_offset;
            let idx_bv = buffer_views.len();
            buffer_views.push(BufferViewDesc {
                byte_offset: idx_offset,
                byte_length: idx_len,
                target: TARGET_ELEMENT_ARRAY_BUFFER,
            });
            let acc = accessors.len();
            accessors.push(AccessorDesc {
                buffer_view: idx_bv,
                component_type: COMPONENT_TYPE_UNSIGNED_INT,
                count: mesh.indices.len(),
                accessor_type: "SCALAR",
                min_max: None,
            });
            Some(acc)
        } else {
            None
        };

        mesh_prims.push(MeshPrimDesc {
            name: mesh.name.clone(),
            pos_accessor: pos_acc,
            norm_accessor: norm_acc,
            idx_accessor: idx_acc,
            material: mesh.material_index,
        });
    }

    let unpadded_bin_len = bin.len();
    align_vec4(&mut bin, 0x00);

    // Serialize glTF 2.0 JSON chunk.
    let json_str = build_gltf_json(doc, &mesh_prims, &accessors, &buffer_views, unpadded_bin_len);
    let mut json_bytes = json_str.into_bytes();
    align_vec4(&mut json_bytes, 0x20);

    let has_bin = !bin.is_empty();
    let total_len = 12
        + 8
        + json_bytes.len()
        + if has_bin { 8 + bin.len() } else { 0 };

    let mut out = Vec::with_capacity(total_len);
    // 12-byte GLB header.
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());

    // Chunk 0: JSON.
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);

    // Chunk 1: BIN (omitted only if empty).
    if has_bin {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
        out.extend_from_slice(&bin);
    }

    Ok(out)
}

fn align_vec4(buf: &mut Vec<u8>, pad: u8) {
    while buf.len() % 4 != 0 {
        buf.push(pad);
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn fmt_f32(v: f32) -> String {
    if !v.is_finite() {
        return String::from("0.0");
    }
    // Use full f32 precision so round-tripped floats match accurately.
    let s = format!("{v:.9}");
    let trimmed = s.trim_end_matches('0');
    if trimmed.ends_with('.') {
        format!("{trimmed}0")
    } else {
        trimmed.to_string()
    }
}

fn build_gltf_json(
    doc: &GltfDocument,
    mesh_prims: &[MeshPrimDesc],
    accessors: &[AccessorDesc],
    buffer_views: &[BufferViewDesc],
    bin_byte_len: usize,
) -> String {
    let mut j = String::with_capacity(1024);
    j.push_str("{\"asset\":{\"version\":\"2.0\",\"generator\":\"Polyamour glTF 2.0\"}");

    // Scene & nodes.
    if !mesh_prims.is_empty() {
        j.push_str(",\"scene\":0,\"scenes\":[{\"nodes\":[");
        for i in 0..mesh_prims.len() {
            if i > 0 {
                j.push(',');
            }
            j.push_str(&i.to_string());
        }
        j.push_str("]}],\"nodes\":[");
        for (i, mp) in mesh_prims.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            j.push_str("{\"name\":");
            j.push_str(&json_escape(&mp.name));
            j.push_str(&format!(",\"mesh\":{i}}}"));
        }
        j.push(']');
    }

    // Materials.
    if !doc.materials.is_empty() {
        j.push_str(",\"materials\":[");
        for (i, mat) in doc.materials.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            j.push_str("{\"name\":");
            j.push_str(&json_escape(&mat.name));
            j.push_str(",\"pbrMetallicRoughness\":{\"baseColorFactor\":[");
            j.push_str(&fmt_f32(mat.base_color[0]));
            j.push(',');
            j.push_str(&fmt_f32(mat.base_color[1]));
            j.push(',');
            j.push_str(&fmt_f32(mat.base_color[2]));
            j.push(',');
            j.push_str(&fmt_f32(mat.base_color[3]));
            j.push_str("],\"metallicFactor\":");
            j.push_str(&fmt_f32(mat.metallic));
            j.push_str(",\"roughnessFactor\":");
            j.push_str(&fmt_f32(mat.roughness));
            j.push_str("},\"emissiveFactor\":[");
            j.push_str(&fmt_f32(mat.emissive[0]));
            j.push(',');
            j.push_str(&fmt_f32(mat.emissive[1]));
            j.push(',');
            j.push_str(&fmt_f32(mat.emissive[2]));
            j.push_str("]}");
        }
        j.push(']');
    }

    // Meshes.
    if !mesh_prims.is_empty() {
        j.push_str(",\"meshes\":[");
        for (i, mp) in mesh_prims.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            j.push_str("{\"name\":");
            j.push_str(&json_escape(&mp.name));
            j.push_str(",\"primitives\":[{\"attributes\":{\"POSITION\":");
            j.push_str(&mp.pos_accessor.to_string());
            if let Some(na) = mp.norm_accessor {
                j.push_str(&format!(",\"NORMAL\":{na}"));
            }
            j.push('}');
            if let Some(ia) = mp.idx_accessor {
                j.push_str(&format!(",\"indices\":{ia}"));
            }
            if let Some(mi) = mp.material {
                j.push_str(&format!(",\"material\":{mi}"));
            }
            j.push_str(&format!(",\"mode\":{PRIMITIVE_MODE_TRIANGLES}}}]}}"));
        }
        j.push(']');
    }

    // Accessors.
    if !accessors.is_empty() {
        j.push_str(",\"accessors\":[");
        for (i, acc) in accessors.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            j.push_str(&format!(
                "{{\"bufferView\":{},\"componentType\":{},\"count\":{},\"type\":\"{}\"",
                acc.buffer_view, acc.component_type, acc.count, acc.accessor_type
            ));
            if let Some((min_v, max_v)) = acc.min_max {
                j.push_str(&format!(
                    ",\"min\":[{},{},{}],\"max\":[{},{},{}]",
                    fmt_f32(min_v[0]),
                    fmt_f32(min_v[1]),
                    fmt_f32(min_v[2]),
                    fmt_f32(max_v[0]),
                    fmt_f32(max_v[1]),
                    fmt_f32(max_v[2]),
                ));
            }
            j.push('}');
        }
        j.push(']');
    }

    // BufferViews.
    if !buffer_views.is_empty() {
        j.push_str(",\"bufferViews\":[");
        for (i, bv) in buffer_views.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            j.push_str(&format!(
                "{{\"buffer\":0,\"byteOffset\":{},\"byteLength\":{},\"target\":{}}}",
                bv.byte_offset, bv.byte_length, bv.target
            ));
        }
        j.push(']');
    }

    // Buffers.
    if bin_byte_len > 0 {
        j.push_str(&format!(",\"buffers\":[{{\"byteLength\":{bin_byte_len}}}]"));
    }

    j.push('}');
    j
}

// ---------------------------------------------------------------------------
// GLB Import (Reader)
// ---------------------------------------------------------------------------

/// Import a glTF 2.0 `.glb` binary buffer into a [`GltfDocument`].
pub fn import_glb(bytes: &[u8]) -> Result<GltfDocument, GltfError> {
    if bytes.len() < 12 {
        return Err(GltfError::TruncatedHeader);
    }

    let magic = read_u32_le(bytes, 0)?;
    if magic != GLB_MAGIC {
        return Err(GltfError::InvalidMagic(magic));
    }
    let version = read_u32_le(bytes, 4)?;
    if version != GLB_VERSION {
        return Err(GltfError::UnsupportedVersion(version));
    }
    let declared_len = read_u32_le(bytes, 8)? as usize;
    if declared_len > bytes.len() || declared_len < 12 {
        return Err(GltfError::InvalidLength {
            declared: declared_len,
            actual: bytes.len(),
        });
    }

    let mut offset = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: &[u8] = &[];

    while offset < declared_len {
        if offset + 8 > declared_len {
            return Err(GltfError::TruncatedChunk);
        }
        let chunk_len = read_u32_le(bytes, offset)? as usize;
        let chunk_type = read_u32_le(bytes, offset + 4)?;
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(chunk_len)
            .ok_or(GltfError::TruncatedChunk)?;
        if data_end > declared_len {
            return Err(GltfError::TruncatedChunk);
        }
        match chunk_type {
            CHUNK_TYPE_JSON if json_slice.is_none() => {
                json_slice = Some(&bytes[data_start..data_end]);
            }
            CHUNK_TYPE_BIN if bin_slice.is_empty() => {
                bin_slice = &bytes[data_start..data_end];
            }
            _ => {}
        }
        offset = data_end;
    }

    let json_bytes = json_slice.ok_or(GltfError::MissingJsonChunk)?;
    let json_str = std::str::from_utf8(json_bytes).map_err(|_| GltfError::InvalidUtf8)?;
    parse_gltf_document(json_str, bin_slice)
}

/// Parse a glTF 2.0 JSON string paired with its binary buffer slice.
pub fn parse_gltf_document(json_str: &str, bin: &[u8]) -> Result<GltfDocument, GltfError> {
    let root = JsonParser::new(json_str).parse()?;

    let buffer_views_val = root
        .get("bufferViews")
        .and_then(JsonValue::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let accessors_val = root
        .get("accessors")
        .and_then(JsonValue::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Parse materials.
    let mut materials = Vec::new();
    if let Some(mats) = root.get("materials").and_then(JsonValue::as_array) {
        for (i, m) in mats.iter().enumerate() {
            let name = m
                .get("name")
                .and_then(JsonValue::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Material_{i}"));

            let mut base_color = [1.0_f32, 1.0, 1.0, 1.0];
            let mut metallic = 1.0_f32;
            let mut roughness = 1.0_f32;
            if let Some(pbr) = m.get("pbrMetallicRoughness") {
                if let Some(arr) = pbr.get("baseColorFactor").and_then(JsonValue::as_array) {
                    if arr.len() >= 4 {
                        base_color = [
                            arr[0].as_f32().unwrap_or(1.0),
                            arr[1].as_f32().unwrap_or(1.0),
                            arr[2].as_f32().unwrap_or(1.0),
                            arr[3].as_f32().unwrap_or(1.0),
                        ];
                    }
                }
                if let Some(mf) = pbr.get("metallicFactor").and_then(JsonValue::as_f32) {
                    metallic = mf;
                }
                if let Some(rf) = pbr.get("roughnessFactor").and_then(JsonValue::as_f32) {
                    roughness = rf;
                }
            }
            let mut emissive = [0.0_f32; 3];
            if let Some(arr) = m.get("emissiveFactor").and_then(JsonValue::as_array) {
                if arr.len() >= 3 {
                    emissive = [
                        arr[0].as_f32().unwrap_or(0.0),
                        arr[1].as_f32().unwrap_or(0.0),
                        arr[2].as_f32().unwrap_or(0.0),
                    ];
                }
            }

            materials.push(GltfMaterial {
                name,
                base_color,
                metallic,
                roughness,
                emissive,
            });
        }
    }

    // Parse meshes & primitives.
    let mut meshes = Vec::new();
    if let Some(mesh_arr) = root.get("meshes").and_then(JsonValue::as_array) {
        for (mi, m) in mesh_arr.iter().enumerate() {
            let base_name = m
                .get("name")
                .and_then(JsonValue::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Mesh_{mi}"));

            let prims = m
                .get("primitives")
                .and_then(JsonValue::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            for (pi, prim) in prims.iter().enumerate() {
                let attrs = prim.get("attributes").ok_or_else(|| {
                    GltfError::InvalidSchema(format!("mesh '{base_name}' primitive missing attributes"))
                })?;

                let pos_idx = attrs
                    .get("POSITION")
                    .and_then(JsonValue::as_usize)
                    .ok_or_else(|| {
                        GltfError::InvalidSchema(format!("mesh '{base_name}' primitive missing POSITION"))
                    })?;
                let positions = read_vec3_accessor(pos_idx, accessors_val, buffer_views_val, bin)?;

                let normals = if let Some(norm_idx) =
                    attrs.get("NORMAL").and_then(JsonValue::as_usize)
                {
                    read_vec3_accessor(norm_idx, accessors_val, buffer_views_val, bin)?
                } else {
                    Vec::new()
                };

                let indices = if let Some(idx_acc) =
                    prim.get("indices").and_then(JsonValue::as_usize)
                {
                    read_indices_accessor(idx_acc, accessors_val, buffer_views_val, bin)?
                } else {
                    (0..positions.len() as u32).collect()
                };

                let material_index = prim.get("material").and_then(JsonValue::as_usize);
                let name = if prims.len() == 1 {
                    base_name.clone()
                } else {
                    format!("{base_name}_{pi}")
                };

                meshes.push(GltfMesh {
                    name,
                    positions,
                    normals,
                    indices,
                    material_index,
                });
            }
        }
    }

    Ok(GltfDocument { meshes, materials })
}

fn accessor_slice<'a>(
    acc_idx: usize,
    accessors: &[JsonValue],
    buffer_views: &[JsonValue],
    bin: &'a [u8],
) -> Result<(u32, usize, usize, &'a [u8]), GltfError> {
    let acc = accessors.get(acc_idx).ok_or_else(|| {
        GltfError::OutOfBounds(format!("accessor index {acc_idx} out of range"))
    })?;
    let bv_idx = acc
        .get("bufferView")
        .and_then(JsonValue::as_usize)
        .ok_or_else(|| GltfError::InvalidSchema("accessor missing bufferView".into()))?;
    let bv = buffer_views.get(bv_idx).ok_or_else(|| {
        GltfError::OutOfBounds(format!("bufferView index {bv_idx} out of range"))
    })?;

    let component_type = acc
        .get("componentType")
        .and_then(JsonValue::as_u32)
        .ok_or_else(|| GltfError::InvalidSchema("accessor missing componentType".into()))?;
    let count = acc
        .get("count")
        .and_then(JsonValue::as_usize)
        .ok_or_else(|| GltfError::InvalidSchema("accessor missing count".into()))?;
    let acc_offset = acc
        .get("byteOffset")
        .and_then(JsonValue::as_usize)
        .unwrap_or(0);

    let bv_offset = bv
        .get("byteOffset")
        .and_then(JsonValue::as_usize)
        .unwrap_or(0);
    let bv_len = bv
        .get("byteLength")
        .and_then(JsonValue::as_usize)
        .ok_or_else(|| GltfError::InvalidSchema("bufferView missing byteLength".into()))?;
    let byte_stride = bv
        .get("byteStride")
        .and_then(JsonValue::as_usize)
        .unwrap_or(0);

    let start = bv_offset
        .checked_add(acc_offset)
        .ok_or_else(|| GltfError::OutOfBounds("offset overflow".into()))?;
    let bv_end = bv_offset
        .checked_add(bv_len)
        .ok_or_else(|| GltfError::OutOfBounds("bufferView end overflow".into()))?;
    if start > bv_end || bv_end > bin.len() {
        return Err(GltfError::OutOfBounds(format!(
            "bufferView [{bv_offset}..{bv_end}] exceeds BIN length {}",
            bin.len()
        )));
    }

    Ok((component_type, count, byte_stride, &bin[start..bv_end]))
}

fn read_vec3_accessor(
    acc_idx: usize,
    accessors: &[JsonValue],
    buffer_views: &[JsonValue],
    bin: &[u8],
) -> Result<Vec<[f32; 3]>, GltfError> {
    let (component_type, count, byte_stride, slice) =
        accessor_slice(acc_idx, accessors, buffer_views, bin)?;
    if component_type != COMPONENT_TYPE_FLOAT {
        return Err(GltfError::UnsupportedComponentType(component_type));
    }
    let stride = if byte_stride == 0 { 12 } else { byte_stride };
    if stride < 12 {
        return Err(GltfError::InvalidSchema("VEC3 byteStride < 12".into()));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * stride;
        if base + 12 > slice.len() {
            return Err(GltfError::OutOfBounds("VEC3 element exceeds bufferView".into()));
        }
        let x = f32::from_le_bytes(slice[base..base + 4].try_into().unwrap());
        let y = f32::from_le_bytes(slice[base + 4..base + 8].try_into().unwrap());
        let z = f32::from_le_bytes(slice[base + 8..base + 12].try_into().unwrap());
        out.push([x, y, z]);
    }
    Ok(out)
}

fn read_indices_accessor(
    acc_idx: usize,
    accessors: &[JsonValue],
    buffer_views: &[JsonValue],
    bin: &[u8],
) -> Result<Vec<u32>, GltfError> {
    let (component_type, count, byte_stride, slice) =
        accessor_slice(acc_idx, accessors, buffer_views, bin)?;
    let elem_size = match component_type {
        COMPONENT_TYPE_UNSIGNED_BYTE => 1,
        COMPONENT_TYPE_UNSIGNED_SHORT => 2,
        COMPONENT_TYPE_UNSIGNED_INT => 4,
        other => return Err(GltfError::UnsupportedComponentType(other)),
    };
    let stride = if byte_stride == 0 { elem_size } else { byte_stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * stride;
        if base + elem_size > slice.len() {
            return Err(GltfError::OutOfBounds(
                "index element exceeds bufferView".into(),
            ));
        }
        let v = match component_type {
            COMPONENT_TYPE_UNSIGNED_BYTE => slice[base] as u32,
            COMPONENT_TYPE_UNSIGNED_SHORT => {
                u16::from_le_bytes(slice[base..base + 2].try_into().unwrap()) as u32
            }
            COMPONENT_TYPE_UNSIGNED_INT => {
                u32::from_le_bytes(slice[base..base + 4].try_into().unwrap())
            }
            _ => unreachable!(),
        };
        out.push(v);
    }
    Ok(out)
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, GltfError> {
    let end = offset.checked_add(4).ok_or(GltfError::TruncatedHeader)?;
    if end > bytes.len() {
        return Err(GltfError::TruncatedHeader);
    }
    Ok(u32::from_le_bytes(bytes[offset..end].try_into().unwrap()))
}

// ---------------------------------------------------------------------------
// Minimal Zero-Dependency Recursive-Descent JSON Parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
#[allow(dead_code)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&Vec<JsonValue>> {
        match self {
            JsonValue::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_f32(&self) -> Option<f32> {
        match self {
            JsonValue::Number(n) => Some(*n as f32),
            _ => None,
        }
    }

    fn as_u32(&self) -> Option<u32> {
        match self {
            JsonValue::Number(n) if *n >= 0.0 => Some(*n as u32),
            _ => None,
        }
    }

    fn as_usize(&self) -> Option<usize> {
        match self {
            JsonValue::Number(n) if *n >= 0.0 => Some(*n as usize),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn parse(&mut self) -> Result<JsonValue, GltfError> {
        self.skip_ws();
        let v = self.parse_value()?;
        self.skip_ws();
        Ok(v)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, GltfError> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.expect_literal(b"null", JsonValue::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            other => Err(GltfError::JsonParse(format!(
                "unexpected byte {other:?} at offset {}",
                self.pos
            ))),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, GltfError> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(GltfError::JsonParse(format!(
                "expected literal at offset {}",
                self.pos
            )))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, GltfError> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(GltfError::JsonParse(format!(
                    "expected ':' at offset {}",
                    self.pos
                )));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(GltfError::JsonParse(format!(
                        "expected ',' or '}}' at offset {}",
                        self.pos
                    )));
                }
            }
        }
        Ok(JsonValue::Object(entries))
    }

    fn parse_array(&mut self) -> Result<JsonValue, GltfError> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(GltfError::JsonParse(format!(
                        "expected ',' or ']' at offset {}",
                        self.pos
                    )));
                }
            }
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, GltfError> {
        if self.peek() != Some(b'"') {
            return Err(GltfError::JsonParse(format!(
                "expected '\"' at offset {}",
                self.pos
            )));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err(GltfError::JsonParse("unterminated string escape".into()));
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err(GltfError::JsonParse("truncated \\u escape".into()));
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| GltfError::JsonParse("invalid \\u hex".into()))?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| GltfError::JsonParse("invalid \\u hex".into()))?;
                        self.pos += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    _ => {
                        return Err(GltfError::JsonParse(format!(
                            "invalid escape '\\{}'",
                            esc as char
                        )));
                    }
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                // Multi-byte UTF-8 sequence starting at `self.pos - 1`.
                let start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[start..])
                    .map_err(|_| GltfError::InvalidUtf8)?;
                let ch = rest.chars().next().ok_or(GltfError::InvalidUtf8)?;
                out.push(ch);
                self.pos = start + ch.len_utf8();
            }
        }
        Err(GltfError::JsonParse("unterminated string".into()))
    }

    fn parse_number(&mut self) -> Result<JsonValue, GltfError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| GltfError::JsonParse("invalid number utf8".into()))?;
        let n: f64 = s
            .parse()
            .map_err(|_| GltfError::JsonParse(format!("invalid number '{s}'")))?;
        Ok(JsonValue::Number(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_document() -> GltfDocument {
        let gold = GltfMaterial::from_pbr(
            "BrushedGold",
            &PbrMaterial {
                base_color: [1.0, 0.766, 0.336],
                metallic: 1.0,
                roughness: 0.25,
                emissive: [0.02, 0.01, 0.0],
                ao: 1.0,
            },
        );
        let matte = GltfMaterial {
            name: "MatteClay".into(),
            base_color: [0.45, 0.22, 0.18, 1.0],
            metallic: 0.0,
            roughness: 0.85,
            emissive: [0.0, 0.0, 0.0],
        };

        let quad = GltfMesh {
            name: "FloorQuad".into(),
            positions: vec![
                [-1.0, 0.0, -1.0],
                [1.0, 0.0, -1.0],
                [1.0, 0.0, 1.0],
                [-1.0, 0.0, 1.0],
            ],
            normals: vec![
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            material_index: Some(0),
        };

        let tri = GltfMesh {
            name: "HeroTri".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.5, 0.0]],
            normals: vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
            indices: vec![0, 1, 2],
            material_index: Some(1),
        };

        GltfDocument {
            meshes: vec![quad, tri],
            materials: vec![gold, matte],
        }
    }

    #[test]
    fn glb_header_and_chunk_alignment() {
        let doc = sample_document();
        let bytes = export_glb(&doc).expect("export_glb should succeed");

        assert!(bytes.len() >= 28);
        assert_eq!(bytes.len() % 4, 0, "GLB length must be 4-byte aligned");
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), GLB_MAGIC);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), GLB_VERSION);
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            bytes.len()
        );

        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json_type = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        assert_eq!(json_type, CHUNK_TYPE_JSON);
        assert_eq!(json_len % 4, 0);

        let bin_hdr = 20 + json_len;
        let bin_len = u32::from_le_bytes(bytes[bin_hdr..bin_hdr + 4].try_into().unwrap()) as usize;
        let bin_type = u32::from_le_bytes(bytes[bin_hdr + 4..bin_hdr + 8].try_into().unwrap());
        assert_eq!(bin_type, CHUNK_TYPE_BIN);
        assert_eq!(bin_len % 4, 0);
        assert_eq!(bin_hdr + 8 + bin_len, bytes.len());
    }

    #[test]
    fn glb_exact_roundtrip_meshes_and_pbr_materials() {
        let original = sample_document();
        let glb = export_glb(&original).expect("export_glb failed");
        let decoded = import_glb(&glb).expect("import_glb failed");

        assert_eq!(decoded.meshes.len(), original.meshes.len());
        assert_eq!(decoded.materials.len(), original.materials.len());

        // Exact bit-for-bit equality on binary mesh attributes (positions, normals, indices).
        for (a, b) in original.meshes.iter().zip(decoded.meshes.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.positions, b.positions);
            assert_eq!(a.normals, b.normals);
            assert_eq!(a.indices, b.indices);
            assert_eq!(a.material_index, b.material_index);
        }

        // Exact material round-trip (JSON float precision <= 1e-6).
        for (a, b) in original.materials.iter().zip(decoded.materials.iter()) {
            assert_eq!(a.name, b.name);
            for i in 0..4 {
                assert!((a.base_color[i] - b.base_color[i]).abs() < 1e-6);
            }
            assert!((a.metallic - b.metallic).abs() < 1e-6);
            assert!((a.roughness - b.roughness).abs() < 1e-6);
            for i in 0..3 {
                assert!((a.emissive[i] - b.emissive[i]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn glb_import_u16_indices_blender_compat() {
        // Construct a minimal GLB using UNSIGNED_SHORT (5123) indices as Blender/Three.js often emit.
        let mut bin = Vec::new();
        let verts: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        for v in &verts {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let idx_offset = bin.len();
        for &i in &[0u16, 1u16, 2u16] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let bin_unpadded = bin.len();
        align_vec4(&mut bin, 0x00);

        let json = format!(
            concat!(
                "{{\"asset\":{{\"version\":\"2.0\"}},",
                "\"meshes\":[{{\"name\":\"BlenderTri\",\"primitives\":[{{\"attributes\":{{\"POSITION\":0}},\"indices\":1}}]}}],",
                "\"accessors\":[",
                "{{\"bufferView\":0,\"componentType\":5126,\"count\":3,\"type\":\"VEC3\"}},",
                "{{\"bufferView\":1,\"componentType\":5123,\"count\":3,\"type\":\"SCALAR\"}}",
                "],",
                "\"bufferViews\":[",
                "{{\"buffer\":0,\"byteOffset\":0,\"byteLength\":36}},",
                "{{\"buffer\":0,\"byteOffset\":{idx_offset},\"byteLength\":6}}",
                "],",
                "\"buffers\":[{{\"byteLength\":{bin_unpadded}}}]}}"
            ),
            idx_offset = idx_offset,
            bin_unpadded = bin_unpadded
        );
        let mut json_bytes = json.into_bytes();
        align_vec4(&mut json_bytes, 0x20);

        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        glb.extend_from_slice(&GLB_VERSION.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
        glb.extend_from_slice(&bin);

        let doc = import_glb(&glb).expect("import u16 GLB should succeed");
        assert_eq!(doc.meshes.len(), 1);
        assert_eq!(doc.meshes[0].name, "BlenderTri");
        assert_eq!(doc.meshes[0].positions, verts);
        assert_eq!(doc.meshes[0].indices, vec![0, 1, 2]);
    }

    #[test]
    fn glb_rejects_corrupt_inputs() {
        assert_eq!(import_glb(&[0u8; 4]), Err(GltfError::TruncatedHeader));

        let mut bad_magic = [0u8; 12];
        bad_magic[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(
            import_glb(&bad_magic),
            Err(GltfError::InvalidMagic(0xDEAD_BEEF))
        );

        let mut bad_ver = [0u8; 12];
        bad_ver[0..4].copy_from_slice(&GLB_MAGIC.to_le_bytes());
        bad_ver[4..8].copy_from_slice(&1u32.to_le_bytes());
        bad_ver[8..12].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(import_glb(&bad_ver), Err(GltfError::UnsupportedVersion(1)));
    }
}
