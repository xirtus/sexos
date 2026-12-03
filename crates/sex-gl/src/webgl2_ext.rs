// SPDX-License-Identifier: GPL-3.0-only
//! WebGL2 / Three.js core state and sampling primitives (`no_std` + `alloc`).
//!
//! Provides standalone, engine-ready building blocks required by real-world
//! Three.js scenes:
//! - [`VertexArrayTable`]: VAO registry with per-attribute bindings (`size`,
//!   `stride`, `offset`, `normalized`, `divisor` for instancing, and
//!   `element_array_buffer`).
//! - [`InstancedDrawCall`]: instanced draw planner computing per-instance
//!   attribute byte offsets (`divisor > 0`) for `drawArraysInstanced` and
//!   `drawElementsInstanced`.
//! - [`UboBindingTable`] & [`Std140Layout`]: Uniform Buffer Object indexed
//!   binding points (`bindBufferBase` / `bindBufferRange`) with GLSL `std140`
//!   alignment helpers.
//! - [`MipTexture`] & [`CubeMapTexture`]: 2x2 box-filter mipmap chain
//!   generator, bilinear/trilinear LOD sampling, and 6-face cube-map
//!   direction lookup (`sample_cubemap` / `sample_cubemap_lod`) for skyboxes
//!   and IBL/PMREM environment maps.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::enums::{
    BYTE, FLOAT, HALF_FLOAT, HALF_FLOAT_OES, INT, SHORT, TEXTURE_CUBE_MAP_POSITIVE_X,
    UNSIGNED_BYTE, UNSIGNED_INT, UNSIGNED_SHORT,
};
use crate::MAX_ATTRIBS;

/// Returns the byte size of a single WebGL vertex attribute component type.
pub const fn component_byte_size(data_type: u32) -> u32 {
    match data_type {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT | HALF_FLOAT | HALF_FLOAT_OES => 2,
        INT | UNSIGNED_INT | FLOAT => 4,
        _ => 4,
    }
}

// ============================================================================
// 1. Vertex Array Objects (VAO)
// ============================================================================

/// A single vertex attribute binding slot inside a [`VertexArrayObject`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexAttribBinding {
    /// Whether `enableVertexAttribArray` is active for this slot.
    pub enabled: bool,
    /// Bound `ARRAY_BUFFER` object ID (`0` = none).
    pub buffer_id: u32,
    /// Number of components per vertex attribute (`1..=4`).
    pub size: u8,
    /// GL component type (e.g. `FLOAT`, `UNSIGNED_BYTE`, `SHORT`).
    pub data_type: u32,
    /// Whether fixed-point integer data is normalized to `[-1, 1]` or `[0, 1]`.
    pub normalized: bool,
    /// Byte stride between consecutive elements (`0` = tightly packed).
    pub stride: u32,
    /// Initial byte offset into the bound buffer.
    pub offset: u32,
    /// Instancing divisor (`0` = per-vertex, `n > 0` = advance every `n` instances).
    pub divisor: u32,
    /// True when configured via `vertexAttribIPointer` (integer shader input).
    pub integer: bool,
}

impl Default for VertexAttribBinding {
    fn default() -> Self {
        Self {
            enabled: false,
            buffer_id: 0,
            size: 4,
            data_type: FLOAT,
            normalized: false,
            stride: 0,
            offset: 0,
            divisor: 0,
            integer: false,
        }
    }
}

impl VertexAttribBinding {
    /// Returns the effective byte stride: `self.stride` if non-zero, otherwise
    /// the tightly packed size `self.size * component_byte_size(self.data_type)`.
    pub const fn effective_stride(&self) -> u32 {
        if self.stride != 0 {
            self.stride
        } else {
            (self.size as u32) * component_byte_size(self.data_type)
        }
    }

    /// Returns `true` if this attribute advances per-instance (`divisor > 0`).
    pub const fn is_instanced(&self) -> bool {
        self.divisor > 0
    }
}

/// Complete state of a WebGL2 Vertex Array Object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexArrayObject {
    /// Per-location attribute bindings (`0..MAX_ATTRIBS`).
    pub attribs: [VertexAttribBinding; MAX_ATTRIBS],
    /// Bound `ELEMENT_ARRAY_BUFFER` object ID (`0` = none).
    pub element_array_buffer: u32,
}

impl Default for VertexArrayObject {
    fn default() -> Self {
        Self {
            attribs: [VertexAttribBinding::default(); MAX_ATTRIBS],
            element_array_buffer: 0,
        }
    }
}

impl VertexArrayObject {
    /// Enables or disables an attribute slot. Returns `false` if out of range.
    pub fn set_enabled(&mut self, index: u32, enabled: bool) -> bool {
        let Some(slot) = self.attribs.get_mut(index as usize) else {
            return false;
        };
        slot.enabled = enabled;
        true
    }

    /// Configures `vertexAttribPointer` on `index`. Returns `false` if `index`
    /// is out of range or `size` is not in `1..=4`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_attrib_pointer(
        &mut self,
        index: u32,
        buffer_id: u32,
        size: u8,
        data_type: u32,
        normalized: bool,
        stride: u32,
        offset: u32,
    ) -> bool {
        if !(1..=4).contains(&size) {
            return false;
        }
        let Some(slot) = self.attribs.get_mut(index as usize) else {
            return false;
        };
        slot.buffer_id = buffer_id;
        slot.size = size;
        slot.data_type = data_type;
        slot.normalized = normalized;
        slot.stride = stride;
        slot.offset = offset;
        slot.integer = false;
        true
    }

    /// Configures `vertexAttribIPointer` on `index`. Returns `false` if `index`
    /// is out of range or `size` is not in `1..=4`.
    pub fn set_attrib_ipointer(
        &mut self,
        index: u32,
        buffer_id: u32,
        size: u8,
        data_type: u32,
        stride: u32,
        offset: u32,
    ) -> bool {
        if !(1..=4).contains(&size) {
            return false;
        }
        let Some(slot) = self.attribs.get_mut(index as usize) else {
            return false;
        };
        slot.buffer_id = buffer_id;
        slot.size = size;
        slot.data_type = data_type;
        slot.normalized = false;
        slot.stride = stride;
        slot.offset = offset;
        slot.integer = true;
        true
    }

    /// Sets `vertexAttribDivisor` for `index`. Returns `false` if out of range.
    pub fn set_divisor(&mut self, index: u32, divisor: u32) -> bool {
        let Some(slot) = self.attribs.get_mut(index as usize) else {
            return false;
        };
        slot.divisor = divisor;
        true
    }

    /// Iterates over `(attrib_index, &VertexAttribBinding)` for all enabled slots.
    pub fn enabled_attribs(&self) -> impl Iterator<Item = (u32, &VertexAttribBinding)> {
        self.attribs
            .iter()
            .enumerate()
            .filter(|(_, a)| a.enabled)
            .map(|(i, a)| (i as u32, a))
    }
}

/// Manages WebGL2 Vertex Array Objects, including the default VAO (`id == 0`).
#[derive(Clone, Debug)]
pub struct VertexArrayTable {
    vaos: BTreeMap<u32, VertexArrayObject>,
    default_vao: VertexArrayObject,
    bound: u32,
    next_id: u32,
}

impl Default for VertexArrayTable {
    fn default() -> Self {
        Self::new()
    }
}

impl VertexArrayTable {
    /// Creates a new VAO table with the default VAO (`0`) bound.
    pub fn new() -> Self {
        Self {
            vaos: BTreeMap::new(),
            default_vao: VertexArrayObject::default(),
            bound: 0,
            next_id: 1,
        }
    }

    /// Allocates and registers a new VAO, returning its non-zero ID.
    pub fn create_vertex_array(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.vaos.insert(id, VertexArrayObject::default());
        id
    }

    /// Registers a VAO under a caller-chosen non-zero ID.
    pub fn create_vertex_array_with_id(&mut self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        self.vaos.insert(id, VertexArrayObject::default());
        if id >= self.next_id {
            self.next_id = id.wrapping_add(1).max(1);
        }
        true
    }

    /// Deletes a VAO by ID. If it was currently bound, rebinds the default VAO (`0`).
    pub fn delete_vertex_array(&mut self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        let removed = self.vaos.remove(&id).is_some();
        if removed && self.bound == id {
            self.bound = 0;
        }
        removed
    }

    /// Binds VAO `id` (`0` binds the default VAO). Returns `false` if `id` does not exist.
    pub fn bind_vertex_array(&mut self, id: u32) -> bool {
        if id == 0 {
            self.bound = 0;
            return true;
        }
        if self.vaos.contains_key(&id) {
            self.bound = id;
            true
        } else {
            false
        }
    }

    /// Returns `true` if `id` is a live non-zero VAO in this table.
    pub fn is_vertex_array(&self, id: u32) -> bool {
        id != 0 && self.vaos.contains_key(&id)
    }

    /// Returns the currently bound VAO ID (`0` for the default VAO).
    pub fn bound_id(&self) -> u32 {
        self.bound
    }

    /// Returns a reference to the currently bound VAO.
    pub fn active(&self) -> &VertexArrayObject {
        if self.bound == 0 {
            &self.default_vao
        } else {
            self.vaos.get(&self.bound).unwrap_or(&self.default_vao)
        }
    }

    /// Returns a mutable reference to the currently bound VAO.
    pub fn active_mut(&mut self) -> &mut VertexArrayObject {
        if self.bound == 0 {
            &mut self.default_vao
        } else {
            self.vaos.entry(self.bound).or_default()
        }
    }

    /// Looks up a VAO by ID (`0` returns the default VAO).
    pub fn get(&self, id: u32) -> Option<&VertexArrayObject> {
        if id == 0 {
            Some(&self.default_vao)
        } else {
            self.vaos.get(&id)
        }
    }

    /// Enables an attribute slot on the currently bound VAO.
    pub fn enable_vertex_attrib_array(&mut self, index: u32) -> bool {
        self.active_mut().set_enabled(index, true)
    }

    /// Disables an attribute slot on the currently bound VAO.
    pub fn disable_vertex_attrib_array(&mut self, index: u32) -> bool {
        self.active_mut().set_enabled(index, false)
    }

    /// Configures `vertexAttribPointer` on the currently bound VAO.
    #[allow(clippy::too_many_arguments)]
    pub fn vertex_attrib_pointer(
        &mut self,
        index: u32,
        buffer_id: u32,
        size: u8,
        data_type: u32,
        normalized: bool,
        stride: u32,
        offset: u32,
    ) -> bool {
        self.active_mut()
            .set_attrib_pointer(index, buffer_id, size, data_type, normalized, stride, offset)
    }

    /// Configures `vertexAttribIPointer` on the currently bound VAO.
    pub fn vertex_attrib_ipointer(
        &mut self,
        index: u32,
        buffer_id: u32,
        size: u8,
        data_type: u32,
        stride: u32,
        offset: u32,
    ) -> bool {
        self.active_mut()
            .set_attrib_ipointer(index, buffer_id, size, data_type, stride, offset)
    }

    /// Sets `vertexAttribDivisor` on the currently bound VAO.
    pub fn vertex_attrib_divisor(&mut self, index: u32, divisor: u32) -> bool {
        self.active_mut().set_divisor(index, divisor)
    }

    /// Binds an `ELEMENT_ARRAY_BUFFER` to the currently bound VAO.
    pub fn bind_element_array_buffer(&mut self, buffer_id: u32) {
        self.active_mut().element_array_buffer = buffer_id;
    }

    /// Clears references to a deleted buffer across the default VAO and all VAOs.
    pub fn unbind_buffer(&mut self, buffer_id: u32) {
        if buffer_id == 0 {
            return;
        }
        let clear = |vao: &mut VertexArrayObject| {
            if vao.element_array_buffer == buffer_id {
                vao.element_array_buffer = 0;
            }
            for a in &mut vao.attribs {
                if a.buffer_id == buffer_id {
                    a.buffer_id = 0;
                }
            }
        };
        clear(&mut self.default_vao);
        for vao in self.vaos.values_mut() {
            clear(vao);
        }
    }
}

// ============================================================================
// 2. Instanced Draw Planner
// ============================================================================

/// Kind of instanced draw call (`drawArraysInstanced` vs `drawElementsInstanced`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstancedDrawKind {
    /// `drawArraysInstanced(mode, first, count, instanceCount)`
    Arrays { first: u32, count: u32 },
    /// `drawElementsInstanced(mode, count, indexType, byteOffset, instanceCount)`
    Elements {
        count: u32,
        index_type: u32,
        byte_offset: u32,
        element_buffer: u32,
    },
}

/// Computed per-instance byte offset for an instanced attribute (`divisor > 0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceAttribOffset {
    pub attrib_index: u32,
    pub buffer_id: u32,
    pub byte_offset: u32,
    pub stride: u32,
    pub size: u8,
    pub data_type: u32,
    pub normalized: bool,
    pub divisor: u32,
}

/// Planner for WebGL2 instanced draws (`drawArraysInstanced` and `drawElementsInstanced`).
///
/// Computes per-instance attribute byte offsets for `divisor > 0` attributes
/// as well as per-vertex offsets for `divisor == 0` attributes, matching the
/// WebGL2 / OpenGL ES 3.0 instancing specification used by Three.js `InstancedMesh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstancedDrawCall {
    /// GL primitive mode (e.g., `TRIANGLES = 0x0004`).
    pub mode: u32,
    /// Arrays or indexed elements specification.
    pub kind: InstancedDrawKind,
    /// Number of instances to render.
    pub instance_count: u32,
    /// Optional base instance offset (defaults to `0`).
    pub base_instance: u32,
}

impl InstancedDrawCall {
    /// Creates a `drawArraysInstanced` draw plan.
    pub const fn arrays(mode: u32, first: u32, count: u32, instance_count: u32) -> Self {
        Self {
            mode,
            kind: InstancedDrawKind::Arrays { first, count },
            instance_count,
            base_instance: 0,
        }
    }

    /// Creates a `drawElementsInstanced` draw plan.
    pub const fn elements(
        mode: u32,
        count: u32,
        index_type: u32,
        byte_offset: u32,
        element_buffer: u32,
        instance_count: u32,
    ) -> Self {
        Self {
            mode,
            kind: InstancedDrawKind::Elements {
                count,
                index_type,
                byte_offset,
                element_buffer,
            },
            instance_count,
            base_instance: 0,
        }
    }

    /// Sets `base_instance` (for `WEBGL_draw_instanced_base_vertex_base_instance`).
    pub const fn with_base_instance(mut self, base_instance: u32) -> Self {
        self.base_instance = base_instance;
        self
    }

    /// Returns the number of vertices or indices drawn per instance.
    pub const fn vertex_count(&self) -> u32 {
        match self.kind {
            InstancedDrawKind::Arrays { count, .. } => count,
            InstancedDrawKind::Elements { count, .. } => count,
        }
    }

    /// Returns `true` if the draw call produces no geometry.
    pub const fn is_empty(&self) -> bool {
        self.instance_count == 0 || self.vertex_count() == 0
    }

    /// Byte size of an index element for `drawElementsInstanced`.
    pub const fn index_byte_size(index_type: u32) -> Option<u32> {
        match index_type {
            UNSIGNED_BYTE => Some(1),
            UNSIGNED_SHORT => Some(2),
            UNSIGNED_INT => Some(4),
            _ => None,
        }
    }

    /// Reads the `i`-th vertex index from an `ELEMENT_ARRAY_BUFFER` byte slice.
    pub fn read_index(
        index_bytes: &[u8],
        index_type: u32,
        byte_offset: u32,
        i: u32,
    ) -> Option<u32> {
        let elem_size = Self::index_byte_size(index_type)? as usize;
        let start = (byte_offset as usize).checked_add((i as usize).checked_mul(elem_size)?)?;
        let end = start.checked_add(elem_size)?;
        let slice = index_bytes.get(start..end)?;
        match index_type {
            UNSIGNED_BYTE => Some(slice[0] as u32),
            UNSIGNED_SHORT => Some(u16::from_le_bytes([slice[0], slice[1]]) as u32),
            UNSIGNED_INT => Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])),
            _ => None,
        }
    }

    /// Computes the exact byte offset into the bound buffer for a single
    /// attribute at `(vertex_index, instance_id)`:
    /// - If `binding.divisor == 0`: `offset + vertex_index * effective_stride`
    /// - If `binding.divisor > 0`: `offset + (instance_id / divisor) * effective_stride`
    pub const fn attrib_byte_offset(
        binding: &VertexAttribBinding,
        vertex_index: u32,
        instance_id: u32,
    ) -> u32 {
        let step = if binding.divisor == 0 {
            vertex_index
        } else {
            instance_id / binding.divisor
        };
        binding
            .offset
            .saturating_add(step.saturating_mul(binding.effective_stride()))
    }

    /// Computes the byte offsets for all enabled instanced (`divisor > 0`)
    /// attributes in `vao` for a specific `instance_id` (0-based within this draw).
    pub fn instance_attrib_offsets(
        &self,
        vao: &VertexArrayObject,
        instance_id: u32,
    ) -> Vec<InstanceAttribOffset> {
        let effective_instance = self.base_instance.saturating_add(instance_id);
        let mut out = Vec::new();
        for (idx, binding) in vao.enabled_attribs() {
            if binding.divisor == 0 {
                continue;
            }
            let stride = binding.effective_stride();
            let step = effective_instance / binding.divisor;
            let byte_offset = binding.offset.saturating_add(step.saturating_mul(stride));
            out.push(InstanceAttribOffset {
                attrib_index: idx,
                buffer_id: binding.buffer_id,
                byte_offset,
                stride,
                size: binding.size,
                data_type: binding.data_type,
                normalized: binding.normalized,
                divisor: binding.divisor,
            });
        }
        out
    }

    /// Produces the full schedule of per-instance attribute offsets across
    /// `0..self.instance_count`.
    pub fn plan_all_instances(&self, vao: &VertexArrayObject) -> Vec<Vec<InstanceAttribOffset>> {
        let mut schedule = Vec::with_capacity(self.instance_count as usize);
        for inst in 0..self.instance_count {
            schedule.push(self.instance_attrib_offsets(vao, inst));
        }
        schedule
    }
}

// ============================================================================
// 3. Uniform Buffer Objects (UBO) & std140 Layout Helper
// ============================================================================

/// Default WebGL2 `UNIFORM_BUFFER_OFFSET_ALIGNMENT` (256 bytes).
pub const DEFAULT_UBO_OFFSET_ALIGNMENT: usize = 256;

/// Default WebGL2 `MAX_UNIFORM_BUFFER_BINDINGS` (spec minimum is 24).
pub const DEFAULT_MAX_UBO_BINDINGS: usize = 24;

/// Errors returned by UBO range binding validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UboError {
    /// Binding point index is >= `max_bindings`.
    IndexOutOfRange,
    /// `offset` is not a multiple of `offset_alignment`.
    MisalignedOffset,
    /// `size` must be greater than zero for `bindBufferRange`.
    InvalidSize,
}

/// An indexed Uniform Buffer Object binding point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UboBinding {
    /// Bound `UNIFORM_BUFFER` ID.
    pub buffer_id: u32,
    /// Starting byte offset (`0` for `bindBufferBase`).
    pub offset: usize,
    /// Explicit byte range (`None` for `bindBufferBase`, `Some(n)` for `bindBufferRange`).
    pub size: Option<usize>,
}

/// GLSL `std140` uniform block member types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Std140Type {
    /// `float`, `int`, `uint`, or `bool` (size 4, align 4).
    Scalar,
    /// `vec2`, `ivec2`, `uvec2`, `bvec2` (size 8, align 8).
    Vec2,
    /// `vec3`, `ivec3`, `uvec3`, `bvec3` (size 12, align 16).
    Vec3,
    /// `vec4`, `ivec4`, `uvec4`, `bvec4` (size 16, align 16).
    Vec4,
    /// `mat2` (2 columns padded to vec4: size 32, align 16).
    Mat2,
    /// `mat3` (3 columns padded to vec4: size 48, align 16).
    Mat3,
    /// `mat4` (4 columns of vec4: size 64, align 16).
    Mat4,
    /// Array of `len` elements; each element stride is rounded up to 16 bytes.
    Array { elem_size: usize, len: usize },
    /// Nested struct whose size is rounded up to a multiple of 16 bytes.
    Struct { size: usize },
}

impl Std140Type {
    /// Base alignment in bytes according to the OpenGL ES 3.0 `std140` layout rules.
    pub const fn base_alignment(&self) -> usize {
        match *self {
            Self::Scalar => 4,
            Self::Vec2 => 8,
            Self::Vec3
            | Self::Vec4
            | Self::Mat2
            | Self::Mat3
            | Self::Mat4
            | Self::Array { .. }
            | Self::Struct { .. } => 16,
        }
    }

    /// Byte size occupied by this member according to `std140` layout rules.
    pub const fn byte_size(&self) -> usize {
        match *self {
            Self::Scalar => 4,
            Self::Vec2 => 8,
            Self::Vec3 => 12,
            Self::Vec4 => 16,
            Self::Mat2 => 32,
            Self::Mat3 => 48,
            Self::Mat4 => 64,
            Self::Array { elem_size, len } => {
                let stride = Std140Layout::align_up(elem_size, 16);
                stride * len
            }
            Self::Struct { size } => Std140Layout::align_up(size, 16),
        }
    }
}

/// Computes GLSL `std140` member byte offsets and total padded block size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Std140Layout {
    cursor: usize,
    offsets: Vec<usize>,
}

impl Std140Layout {
    /// Creates an empty `std140` layout builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rounds `offset` up to the next multiple of `alignment` (must be > 0).
    pub const fn align_up(offset: usize, alignment: usize) -> usize {
        if alignment <= 1 {
            return offset;
        }
        let rem = offset % alignment;
        if rem == 0 {
            offset
        } else {
            offset + (alignment - rem)
        }
    }

    /// Appends a member of type `ty`, returning its aligned byte offset.
    pub fn push(&mut self, ty: Std140Type) -> usize {
        let aligned = Self::align_up(self.cursor, ty.base_alignment());
        self.offsets.push(aligned);
        self.cursor = aligned + ty.byte_size();
        aligned
    }

    /// Returns the total block size rounded up to a 16-byte `std140` boundary.
    pub fn finish(&self) -> usize {
        Self::align_up(self.cursor, 16)
    }

    /// Returns all computed member offsets in declaration order.
    pub fn offsets(&self) -> &[usize] {
        &self.offsets
    }
}

/// WebGL2 Uniform Buffer Object indexed binding table (`bindBufferBase` /
/// `bindBufferRange` / `uniformBlockBinding`).
#[derive(Clone, Debug)]
pub struct UboBindingTable {
    offset_alignment: usize,
    bindings: Vec<Option<UboBinding>>,
    /// Maps `(program_id, uniform_block_index)` -> indexed UBO binding point.
    block_bindings: BTreeMap<(u32, u32), u32>,
}

impl Default for UboBindingTable {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_UBO_BINDINGS)
    }
}

impl UboBindingTable {
    /// Creates a table with `max_bindings` slots and default 256-byte offset alignment.
    pub fn new(max_bindings: usize) -> Self {
        Self::with_alignment(max_bindings, DEFAULT_UBO_OFFSET_ALIGNMENT)
    }

    /// Creates a table with custom slot count and `UNIFORM_BUFFER_OFFSET_ALIGNMENT`.
    pub fn with_alignment(max_bindings: usize, offset_alignment: usize) -> Self {
        Self {
            offset_alignment: offset_alignment.max(1),
            bindings: vec![None; max_bindings],
            block_bindings: BTreeMap::new(),
        }
    }

    /// Maximum number of indexed UBO binding points.
    pub fn max_bindings(&self) -> usize {
        self.bindings.len()
    }

    /// Configured `UNIFORM_BUFFER_OFFSET_ALIGNMENT`.
    pub fn offset_alignment(&self) -> usize {
        self.offset_alignment
    }

    /// Implements `gl.bindBufferBase(UNIFORM_BUFFER, index, buffer_id)`.
    /// Passing `buffer_id == 0` unbinds the slot.
    pub fn bind_buffer_base(&mut self, index: u32, buffer_id: u32) -> Result<(), UboError> {
        let Some(slot) = self.bindings.get_mut(index as usize) else {
            return Err(UboError::IndexOutOfRange);
        };
        if buffer_id == 0 {
            *slot = None;
        } else {
            *slot = Some(UboBinding {
                buffer_id,
                offset: 0,
                size: None,
            });
        }
        Ok(())
    }

    /// Implements `gl.bindBufferRange(UNIFORM_BUFFER, index, buffer_id, offset, size)`.
    pub fn bind_buffer_range(
        &mut self,
        index: u32,
        buffer_id: u32,
        offset: usize,
        size: usize,
    ) -> Result<(), UboError> {
        let Some(slot) = self.bindings.get_mut(index as usize) else {
            return Err(UboError::IndexOutOfRange);
        };
        if buffer_id == 0 {
            *slot = None;
            return Ok(());
        }
        if offset % self.offset_alignment != 0 {
            return Err(UboError::MisalignedOffset);
        }
        if size == 0 {
            return Err(UboError::InvalidSize);
        }
        *slot = Some(UboBinding {
            buffer_id,
            offset,
            size: Some(size),
        });
        Ok(())
    }

    /// Unbinds `buffer_id` from all binding points (e.g. on `deleteBuffer`).
    pub fn unbind_buffer(&mut self, buffer_id: u32) {
        if buffer_id == 0 {
            return;
        }
        for slot in &mut self.bindings {
            if matches!(slot, Some(b) if b.buffer_id == buffer_id) {
                *slot = None;
            }
        }
    }

    /// Returns the binding at `index`, if any.
    pub fn get(&self, index: u32) -> Option<UboBinding> {
        self.bindings.get(index as usize).copied().flatten()
    }

    /// Implements `gl.uniformBlockBinding(program_id, block_index, binding_point)`.
    pub fn set_block_binding(
        &mut self,
        program_id: u32,
        block_index: u32,
        binding_point: u32,
    ) -> Result<(), UboError> {
        if (binding_point as usize) >= self.bindings.len() {
            return Err(UboError::IndexOutOfRange);
        }
        self.block_bindings
            .insert((program_id, block_index), binding_point);
        Ok(())
    }

    /// Looks up the UBO binding point assigned to `(program_id, block_index)`.
    pub fn get_block_binding(&self, program_id: u32, block_index: u32) -> Option<u32> {
        self.block_bindings.get(&(program_id, block_index)).copied()
    }

    /// Resolves the active byte slice for binding point `index` against `buffer_data`.
    pub fn resolve_slice<'a>(&self, index: u32, buffer_data: &'a [u8]) -> Option<&'a [u8]> {
        let binding = self.get(index)?;
        if binding.offset > buffer_data.len() {
            return None;
        }
        let end = match binding.size {
            Some(sz) => binding.offset.saturating_add(sz).min(buffer_data.len()),
            None => buffer_data.len(),
        };
        Some(&buffer_data[binding.offset..end])
    }
}

// ============================================================================
// 4. Mipmap Chain Generator, Trilinear Sampler & 6-Face CubeMap Sampler
// ============================================================================

/// Texture coordinate wrap mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WrapMode {
    #[default]
    Repeat,
    ClampToEdge,
    MirroredRepeat,
}

impl WrapMode {
    /// Wraps an integer texel coordinate `i` into `0..n`.
    pub fn wrap(self, i: i32, n: i32) -> i32 {
        if n <= 1 {
            return 0;
        }
        match self {
            Self::ClampToEdge => i.clamp(0, n - 1),
            Self::MirroredRepeat => {
                let p = i.rem_euclid(2 * n);
                if p < n { p } else { 2 * n - 1 - p }
            }
            Self::Repeat => i.rem_euclid(n),
        }
    }
}

/// Texture filtering mode (minification / magnification).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterMode {
    Nearest,
    Linear,
    NearestMipmapNearest,
    LinearMipmapNearest,
    NearestMipmapLinear,
    #[default]
    LinearMipmapLinear,
}

/// A single 2D mip level holding linear RGBA float texels (`[r, g, b, a]`).
#[derive(Clone, Debug, PartialEq)]
pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[f32; 4]>,
}

impl MipLevel {
    /// Creates a new mip level from explicit RGBA float texels.
    pub fn new(width: u32, height: u32, rgba: Vec<[f32; 4]>) -> Self {
        let expected = (width as usize).saturating_mul(height as usize);
        let mut data = rgba;
        data.resize(expected, [0.0, 0.0, 0.0, 1.0]);
        Self {
            width: width.max(1),
            height: height.max(1),
            rgba: data,
        }
    }

    /// Creates a mip level from packed RGBA8 bytes (`[r, g, b, a, ...]`).
    pub fn from_rgba8(width: u32, height: u32, bytes: &[u8]) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut rgba = Vec::with_capacity(count);
        for i in 0..count {
            let base = i * 4;
            let texel = if base + 3 < bytes.len() {
                [
                    bytes[base] as f32 / 255.0,
                    bytes[base + 1] as f32 / 255.0,
                    bytes[base + 2] as f32 / 255.0,
                    bytes[base + 3] as f32 / 255.0,
                ]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            rgba.push(texel);
        }
        Self {
            width: width.max(1),
            height: height.max(1),
            rgba,
        }
    }

    /// Creates a solid-color mip level.
    pub fn solid(width: u32, height: u32, color: [f32; 4]) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            width: w,
            height: h,
            rgba: vec![color; (w as usize) * (h as usize)],
        }
    }

    /// Generates the next mip level using a 2x2 box filter average.
    pub fn downsample_2x2(&self) -> Self {
        let next_w = (self.width / 2).max(1);
        let next_h = (self.height / 2).max(1);
        let sw = self.width as usize;
        let sh = self.height as usize;
        let at = |x: usize, y: usize| -> [f32; 4] {
            let cx = x.min(sw - 1);
            let cy = y.min(sh - 1);
            self.rgba[cy * sw + cx]
        };

        let mut out = Vec::with_capacity((next_w as usize) * (next_h as usize));
        for y in 0..next_h as usize {
            for x in 0..next_w as usize {
                let p00 = at(2 * x, 2 * y);
                let p10 = at(2 * x + 1, 2 * y);
                let p01 = at(2 * x, 2 * y + 1);
                let p11 = at(2 * x + 1, 2 * y + 1);
                out.push([
                    (p00[0] + p10[0] + p01[0] + p11[0]) * 0.25,
                    (p00[1] + p10[1] + p01[1] + p11[1]) * 0.25,
                    (p00[2] + p10[2] + p01[2] + p11[2]) * 0.25,
                    (p00[3] + p10[3] + p01[3] + p11[3]) * 0.25,
                ]);
            }
        }
        Self {
            width: next_w,
            height: next_h,
            rgba: out,
        }
    }

    /// Fetches a single texel with wrap modes applied.
    pub fn fetch(&self, x: i32, y: i32, wrap_s: WrapMode, wrap_t: WrapMode) -> [f32; 4] {
        let wx = wrap_s.wrap(x, self.width as i32) as usize;
        let wy = wrap_t.wrap(y, self.height as i32) as usize;
        self.rgba[wy * (self.width as usize) + wx]
    }

    /// Nearest-neighbor sample at normalized UV coordinates `(u, v)`.
    pub fn sample_nearest(&self, u: f32, v: f32, wrap_s: WrapMode, wrap_t: WrapMode) -> [f32; 4] {
        let x = libm::floorf(u * self.width as f32) as i32;
        let y = libm::floorf(v * self.height as f32) as i32;
        self.fetch(x, y, wrap_s, wrap_t)
    }

    /// Bilinear filtered sample at normalized UV coordinates `(u, v)`.
    pub fn sample_bilinear(&self, u: f32, v: f32, wrap_s: WrapMode, wrap_t: WrapMode) -> [f32; 4] {
        let su = u * self.width as f32 - 0.5;
        let sv = v * self.height as f32 - 0.5;
        let x0f = libm::floorf(su);
        let y0f = libm::floorf(sv);
        let fx = su - x0f;
        let fy = sv - y0f;
        let x0 = x0f as i32;
        let y0 = y0f as i32;

        let c00 = self.fetch(x0, y0, wrap_s, wrap_t);
        let c10 = self.fetch(x0 + 1, y0, wrap_s, wrap_t);
        let c01 = self.fetch(x0, y0 + 1, wrap_s, wrap_t);
        let c11 = self.fetch(x0 + 1, y0 + 1, wrap_s, wrap_t);

        let mut out = [0.0f32; 4];
        for k in 0..4 {
            let top = c00[k] + (c10[k] - c00[k]) * fx;
            let bot = c01[k] + (c11[k] - c01[k]) * fx;
            out[k] = top + (bot - top) * fy;
        }
        out
    }
}

/// 2D texture with an optional full mipmap chain and bilinear/trilinear sampling.
#[derive(Clone, Debug)]
pub struct MipTexture {
    pub levels: Vec<MipLevel>,
    pub wrap_s: WrapMode,
    pub wrap_t: WrapMode,
    pub min_filter: FilterMode,
    pub mag_filter: FilterMode,
}

impl MipTexture {
    /// Creates a texture containing only base level 0.
    pub fn new(base: MipLevel) -> Self {
        Self {
            levels: vec![base],
            wrap_s: WrapMode::Repeat,
            wrap_t: WrapMode::Repeat,
            min_filter: FilterMode::LinearMipmapLinear,
            mag_filter: FilterMode::Linear,
        }
    }

    /// Creates a texture from packed RGBA8 base level bytes.
    pub fn from_rgba8(width: u32, height: u32, bytes: &[u8]) -> Self {
        Self::new(MipLevel::from_rgba8(width, height, bytes))
    }

    /// Generates the full 2x2 box-downsampled mipmap chain down to `1x1`.
    pub fn generate_mipmaps(&mut self) {
        if self.levels.is_empty() {
            return;
        }
        self.levels.truncate(1);
        loop {
            let last = self.levels.last().unwrap();
            if last.width <= 1 && last.height <= 1 {
                break;
            }
            let next = last.downsample_2x2();
            self.levels.push(next);
        }
    }

    /// Number of mip levels currently stored (1 before `generate_mipmaps`).
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    /// Returns a reference to mip level `idx`.
    pub fn level(&self, idx: usize) -> Option<&MipLevel> {
        self.levels.get(idx)
    }

    /// Bilinearly samples a specific mip level (clamped to valid range).
    pub fn sample_bilinear(&self, u: f32, v: f32, level: usize) -> [f32; 4] {
        if self.levels.is_empty() {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let idx = level.min(self.levels.len() - 1);
        self.levels[idx].sample_bilinear(u, v, self.wrap_s, self.wrap_t)
    }

    /// Explicitly performs trilinear sampling across mip levels at `lod`.
    pub fn sample_trilinear(&self, u: f32, v: f32, lod: f32) -> [f32; 4] {
        if self.levels.is_empty() {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let max_lod = (self.levels.len() - 1) as f32;
        let clamped = if lod.is_nan() { 0.0 } else { lod.clamp(0.0, max_lod) };
        let lo = libm::floorf(clamped) as usize;
        let hi = (lo + 1).min(self.levels.len() - 1);
        let frac = clamped - (lo as f32);
        let a = self.levels[lo].sample_bilinear(u, v, self.wrap_s, self.wrap_t);
        if lo == hi || frac == 0.0 {
            return a;
        }
        let b = self.levels[hi].sample_bilinear(u, v, self.wrap_s, self.wrap_t);
        [
            a[0] + (b[0] - a[0]) * frac,
            a[1] + (b[1] - a[1]) * frac,
            a[2] + (b[2] - a[2]) * frac,
            a[3] + (b[3] - a[3]) * frac,
        ]
    }

    /// Samples the texture at `(u, v)` and level-of-detail `lod` according to
    /// `mag_filter` (when `lod <= 0.0`) or `min_filter` (when `lod > 0.0`).
    pub fn sample_lod(&self, u: f32, v: f32, lod: f32) -> [f32; 4] {
        if self.levels.is_empty() {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let lod = if lod.is_nan() { 0.0 } else { lod };
        if lod <= 0.0 {
            return match self.mag_filter {
                FilterMode::Nearest => self.levels[0].sample_nearest(u, v, self.wrap_s, self.wrap_t),
                _ => self.levels[0].sample_bilinear(u, v, self.wrap_s, self.wrap_t),
            };
        }

        let max_idx = self.levels.len() - 1;
        match self.min_filter {
            FilterMode::Nearest => self.levels[0].sample_nearest(u, v, self.wrap_s, self.wrap_t),
            FilterMode::Linear => self.levels[0].sample_bilinear(u, v, self.wrap_s, self.wrap_t),
            FilterMode::NearestMipmapNearest => {
                let idx = (libm::floorf(lod + 0.5) as usize).min(max_idx);
                self.levels[idx].sample_nearest(u, v, self.wrap_s, self.wrap_t)
            }
            FilterMode::LinearMipmapNearest => {
                let idx = (libm::floorf(lod + 0.5) as usize).min(max_idx);
                self.levels[idx].sample_bilinear(u, v, self.wrap_s, self.wrap_t)
            }
            FilterMode::NearestMipmapLinear => {
                let clamped = lod.clamp(0.0, max_idx as f32);
                let lo = libm::floorf(clamped) as usize;
                let hi = (lo + 1).min(max_idx);
                let frac = clamped - (lo as f32);
                let a = self.levels[lo].sample_nearest(u, v, self.wrap_s, self.wrap_t);
                if lo == hi || frac == 0.0 {
                    return a;
                }
                let b = self.levels[hi].sample_nearest(u, v, self.wrap_s, self.wrap_t);
                [
                    a[0] + (b[0] - a[0]) * frac,
                    a[1] + (b[1] - a[1]) * frac,
                    a[2] + (b[2] - a[2]) * frac,
                    a[3] + (b[3] - a[3]) * frac,
                ]
            }
            FilterMode::LinearMipmapLinear => self.sample_trilinear(u, v, lod),
        }
    }
}

/// The 6 faces of a WebGL2 cube map in GL target order (`+X, -X, +Y, -Y, +Z, -Z`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum CubeFace {
    PositiveX = 0,
    NegativeX = 1,
    PositiveY = 2,
    NegativeY = 3,
    PositiveZ = 4,
    NegativeZ = 5,
}

impl CubeFace {
    /// Returns the face index `0..6`.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Converts a `0..6` index into a [`CubeFace`].
    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::PositiveX),
            1 => Some(Self::NegativeX),
            2 => Some(Self::PositiveY),
            3 => Some(Self::NegativeY),
            4 => Some(Self::PositiveZ),
            5 => Some(Self::NegativeZ),
            _ => None,
        }
    }

    /// Converts a GL cube-map face target (`TEXTURE_CUBE_MAP_POSITIVE_X..+6`).
    pub const fn from_gl_target(target: u32) -> Option<Self> {
        if target < TEXTURE_CUBE_MAP_POSITIVE_X {
            return None;
        }
        Self::from_index((target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize)
    }
}

/// 6-face CubeMap texture with per-face mipmaps and direction lookup
/// (`sample_cubemap` / `sample_cubemap_lod`) for Three.js skyboxes & IBL.
#[derive(Clone, Debug)]
pub struct CubeMapTexture {
    pub faces: [MipTexture; 6],
}

impl CubeMapTexture {
    /// Builds a cube map from 6 base face levels (`[+X, -X, +Y, -Y, +Z, -Z]`).
    /// Each face is configured with `ClampToEdge` wrapping for seamless edges.
    pub fn new(faces: [MipLevel; 6]) -> Self {
        let [px, nx, py, ny, pz, nz] = faces;
        let make = |lvl: MipLevel| {
            let mut tex = MipTexture::new(lvl);
            tex.wrap_s = WrapMode::ClampToEdge;
            tex.wrap_t = WrapMode::ClampToEdge;
            tex
        };
        Self {
            faces: [
                make(px),
                make(nx),
                make(py),
                make(ny),
                make(pz),
                make(nz),
            ],
        }
    }

    /// Convenience constructor creating a cube map with solid-color faces.
    pub fn from_solid_faces(size: u32, colors: [[f32; 4]; 6]) -> Self {
        Self::new([
            MipLevel::solid(size, size, colors[0]),
            MipLevel::solid(size, size, colors[1]),
            MipLevel::solid(size, size, colors[2]),
            MipLevel::solid(size, size, colors[3]),
            MipLevel::solid(size, size, colors[4]),
            MipLevel::solid(size, size, colors[5]),
        ])
    }

    /// Generates the full mipmap chain for all 6 faces.
    pub fn generate_mipmaps(&mut self) {
        for face in &mut self.faces {
            face.generate_mipmaps();
        }
    }

    /// Updates minification and magnification filters across all 6 faces.
    pub fn set_filters(&mut self, min_filter: FilterMode, mag_filter: FilterMode) {
        for face in &mut self.faces {
            face.min_filter = min_filter;
            face.mag_filter = mag_filter;
        }
    }

    /// Returns a reference to one face's [`MipTexture`].
    pub fn face(&self, face: CubeFace) -> &MipTexture {
        &self.faces[face.index()]
    }

    /// Returns a mutable reference to one face's [`MipTexture`].
    pub fn face_mut(&mut self, face: CubeFace) -> &mut MipTexture {
        &mut self.faces[face.index()]
    }

    /// Projects a 3D direction vector `(x, y, z)` onto a `(CubeFace, u, v)`
    /// pair using the OpenGL ES 3.0 / WebGL2 major-axis cube map specification.
    pub fn direction_to_face_uv(dir: [f32; 3]) -> (CubeFace, f32, f32) {
        let (x, y, z) = (dir[0], dir[1], dir[2]);
        let (ax, ay, az) = (libm::fabsf(x), libm::fabsf(y), libm::fabsf(z));
        let (face, sc, tc, ma) = if ax >= ay && ax >= az {
            if x >= 0.0 {
                (CubeFace::PositiveX, -z, -y, ax)
            } else {
                (CubeFace::NegativeX, z, -y, ax)
            }
        } else if ay >= az {
            if y >= 0.0 {
                (CubeFace::PositiveY, x, z, ay)
            } else {
                (CubeFace::NegativeY, x, -z, ay)
            }
        } else if z >= 0.0 {
            (CubeFace::PositiveZ, x, -y, az)
        } else {
            (CubeFace::NegativeZ, -x, -y, az)
        };

        if ma == 0.0 || !ma.is_finite() {
            return (face, 0.5, 0.5);
        }
        let u = 0.5 * (sc / ma + 1.0);
        let v = 0.5 * (tc / ma + 1.0);
        (face, u, v)
    }

    /// Samples the cube map in direction `dir` at base LOD `0.0`.
    pub fn sample_cubemap(&self, dir: [f32; 3]) -> [f32; 4] {
        self.sample_cubemap_lod(dir, 0.0)
    }

    /// Samples the cube map in direction `dir` at explicit mip `lod`
    /// (for Three.js IBL / PMREM roughness-based environment sampling).
    pub fn sample_cubemap_lod(&self, dir: [f32; 3], lod: f32) -> [f32; 4] {
        let (face, u, v) = Self::direction_to_face_uv(dir);
        self.faces[face.index()].sample_lod(u, v, lod)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        libm::fabsf(a - b) <= eps
    }

    fn approx4(a: [f32; 4], b: [f32; 4], eps: f32) -> bool {
        (0..4).all(|k| approx(a[k], b[k], eps))
    }

    // ---- VAO Tests ----

    #[test]
    fn vao_lifecycle_and_bindings() {
        let mut table = VertexArrayTable::new();
        assert_eq!(table.bound_id(), 0);
        assert!(!table.is_vertex_array(0));

        let vao1 = table.create_vertex_array();
        let vao2 = table.create_vertex_array();
        assert_ne!(vao1, vao2);
        assert!(table.is_vertex_array(vao1));
        assert!(table.bind_vertex_array(vao1));
        assert_eq!(table.bound_id(), vao1);

        assert!(table.enable_vertex_attrib_array(0));
        assert!(table.vertex_attrib_pointer(0, 10, 3, FLOAT, false, 24, 0));
        assert!(table.enable_vertex_attrib_array(1));
        assert!(table.vertex_attrib_pointer(1, 11, 4, UNSIGNED_BYTE, true, 0, 16));
        assert!(table.vertex_attrib_divisor(1, 2));
        table.bind_element_array_buffer(99);

        // Switch to vao2 and verify isolation.
        assert!(table.bind_vertex_array(vao2));
        assert_eq!(table.active().element_array_buffer, 0);
        assert!(!table.active().attribs[0].enabled);

        // Switch back to vao1 and verify state preserved.
        assert!(table.bind_vertex_array(vao1));
        assert_eq!(table.active().element_array_buffer, 99);
        assert_eq!(table.active().attribs[0].effective_stride(), 24);
        assert_eq!(table.active().attribs[1].effective_stride(), 4);
        assert_eq!(table.active().attribs[1].divisor, 2);
        assert!(table.active().attribs[1].normalized);

        // Deleting currently bound VAO rebinds default VAO 0.
        assert!(table.delete_vertex_array(vao1));
        assert_eq!(table.bound_id(), 0);
        assert!(!table.is_vertex_array(vao1));
        assert!(!table.bind_vertex_array(vao1));
    }

    #[test]
    fn vao_rejects_invalid_indices_and_sizes() {
        let mut table = VertexArrayTable::new();
        assert!(!table.enable_vertex_attrib_array(MAX_ATTRIBS as u32));
        assert!(!table.vertex_attrib_pointer(0, 1, 0, FLOAT, false, 0, 0));
        assert!(!table.vertex_attrib_pointer(0, 1, 5, FLOAT, false, 0, 0));
        assert!(!table.vertex_attrib_divisor(MAX_ATTRIBS as u32, 1));
        assert!(!table.create_vertex_array_with_id(0));
    }

    #[test]
    fn vao_unbind_buffer_clears_references() {
        let mut table = VertexArrayTable::new();
        let vao = table.create_vertex_array();
        table.bind_vertex_array(vao);
        table.vertex_attrib_pointer(0, 42, 3, FLOAT, false, 0, 0);
        table.bind_element_array_buffer(42);
        table.unbind_buffer(42);
        assert_eq!(table.active().attribs[0].buffer_id, 0);
        assert_eq!(table.active().element_array_buffer, 0);
    }

    // ---- Instanced Draw Planner Tests ----

    #[test]
    fn instanced_draw_arrays_divisor_offsets() {
        let mut vao = VertexArrayObject::default();
        // Attrib 0: per-vertex position (divisor = 0)
        vao.set_enabled(0, true);
        vao.set_attrib_pointer(0, 1, 3, FLOAT, false, 12, 0);
        // Attrib 1: per-instance transform column (divisor = 1, stride = 64, offset = 16)
        vao.set_enabled(1, true);
        vao.set_attrib_pointer(1, 2, 4, FLOAT, false, 64, 16);
        vao.set_divisor(1, 1);
        // Attrib 2: shared per-2-instances color (divisor = 2, tightly packed vec4 = 16)
        vao.set_enabled(2, true);
        vao.set_attrib_pointer(2, 3, 4, FLOAT, false, 0, 8);
        vao.set_divisor(2, 2);

        let draw = InstancedDrawCall::arrays(0x0004, 0, 36, 4);
        assert!(!draw.is_empty());
        assert_eq!(draw.vertex_count(), 36);

        let schedule = draw.plan_all_instances(&vao);
        assert_eq!(schedule.len(), 4);

        // Only divisor > 0 attributes appear in instance_attrib_offsets.
        assert_eq!(schedule[0].len(), 2);
        assert_eq!(schedule[0][0].attrib_index, 1);
        assert_eq!(schedule[0][0].byte_offset, 16); // 16 + 0 * 64
        assert_eq!(schedule[0][1].attrib_index, 2);
        assert_eq!(schedule[0][1].byte_offset, 8); // 8 + (0 / 2) * 16

        assert_eq!(schedule[1][0].byte_offset, 80); // 16 + 1 * 64
        assert_eq!(schedule[1][1].byte_offset, 8); // 8 + (1 / 2) * 16

        assert_eq!(schedule[2][0].byte_offset, 144); // 16 + 2 * 64
        assert_eq!(schedule[2][1].byte_offset, 24); // 8 + (2 / 2) * 16

        assert_eq!(schedule[3][0].byte_offset, 208); // 16 + 3 * 64
        assert_eq!(schedule[3][1].byte_offset, 24); // 8 + (3 / 2) * 16

        // Per-vertex attrib offset uses vertex_index, ignoring instance_id.
        assert_eq!(InstancedDrawCall::attrib_byte_offset(&vao.attribs[0], 5, 3), 60);
    }

    #[test]
    fn instanced_draw_elements_and_base_instance() {
        let mut vao = VertexArrayObject::default();
        vao.element_array_buffer = 7;
        vao.set_enabled(3, true);
        vao.set_attrib_pointer(3, 8, 4, FLOAT, false, 16, 0);
        vao.set_divisor(3, 1);

        let draw = InstancedDrawCall::elements(0x0004, 6, UNSIGNED_SHORT, 4, 7, 2)
            .with_base_instance(10);
        let offs = draw.instance_attrib_offsets(&vao, 1);
        // effective_instance = 10 + 1 = 11 -> 11 * 16 = 176
        assert_eq!(offs[0].byte_offset, 176);

        // Verify element index reading for u8, u16, u32.
        let idx_u16: [u8; 8] = [0, 0, 0, 0, 1, 0, 2, 0];
        assert_eq!(InstancedDrawCall::read_index(&idx_u16, UNSIGNED_SHORT, 4, 0), Some(1));
        assert_eq!(InstancedDrawCall::read_index(&idx_u16, UNSIGNED_SHORT, 4, 1), Some(2));
        assert_eq!(InstancedDrawCall::read_index(&idx_u16, UNSIGNED_SHORT, 4, 2), None);

        let idx_u32: [u8; 8] = [0x05, 0x00, 0x01, 0x00, 0xFF, 0x00, 0x00, 0x00];
        assert_eq!(InstancedDrawCall::read_index(&idx_u32, UNSIGNED_INT, 0, 0), Some(0x10005));
        assert_eq!(InstancedDrawCall::read_index(&idx_u32, UNSIGNED_INT, 0, 1), Some(0xFF));
    }

    // ---- UBO & std140 Tests ----

    #[test]
    fn std140_layout_matches_glsl_rules() {
        // struct CameraBlock {
        //   mat4 viewProjection; // offset 0, size 64
        //   vec3 cameraPos;      // offset 64, size 12
        //   float time;          // offset 76, size 4 (packs right after vec3!)
        //   vec2 resolution;     // offset 80, size 8
        //   vec3 lightDir;       // offset 96 (aligned to 16), size 12
        //   float weights[3];    // offset 112 (aligned to 16), stride 16 * 3 = 48
        // };                     // total = 160
        let mut layout = Std140Layout::new();
        assert_eq!(layout.push(Std140Type::Mat4), 0);
        assert_eq!(layout.push(Std140Type::Vec3), 64);
        assert_eq!(layout.push(Std140Type::Scalar), 76);
        assert_eq!(layout.push(Std140Type::Vec2), 80);
        assert_eq!(layout.push(Std140Type::Vec3), 96);
        assert_eq!(layout.push(Std140Type::Array { elem_size: 4, len: 3 }), 112);
        assert_eq!(layout.finish(), 160);
    }

    #[test]
    fn ubo_binding_table_base_range_and_slice() {
        let mut ubo = UboBindingTable::new(8);
        assert_eq!(ubo.max_bindings(), 8);
        assert_eq!(ubo.offset_alignment(), 256);

        // bindBufferBase
        assert_eq!(ubo.bind_buffer_base(0, 100), Ok(()));
        assert_eq!(
            ubo.get(0),
            Some(UboBinding {
                buffer_id: 100,
                offset: 0,
                size: None,
            })
        );

        // bindBufferRange validation
        assert_eq!(
            ubo.bind_buffer_range(1, 101, 128, 64),
            Err(UboError::MisalignedOffset)
        );
        assert_eq!(
            ubo.bind_buffer_range(1, 101, 256, 0),
            Err(UboError::InvalidSize)
        );
        assert_eq!(
            ubo.bind_buffer_range(99, 101, 256, 64),
            Err(UboError::IndexOutOfRange)
        );
        assert_eq!(ubo.bind_buffer_range(1, 101, 256, 64), Ok(()));

        // uniformBlockBinding
        assert_eq!(ubo.set_block_binding(5, 0, 1), Ok(()));
        assert_eq!(ubo.get_block_binding(5, 0), Some(1));
        assert_eq!(ubo.set_block_binding(5, 0, 8), Err(UboError::IndexOutOfRange));

        // Slice resolution
        let mut buf = vec![0u8; 512];
        buf[256] = 0xAB;
        buf[319] = 0xCD;
        let slice = ubo.resolve_slice(1, &buf).unwrap();
        assert_eq!(slice.len(), 64);
        assert_eq!(slice[0], 0xAB);
        assert_eq!(slice[63], 0xCD);

        // Deleting buffer clears binding
        ubo.unbind_buffer(101);
        assert_eq!(ubo.get(1), None);
    }

    // ---- Mipmap & Trilinear Sampling Tests ----

    #[test]
    fn mipmap_chain_generation_and_trilinear_sampling() {
        // 4x4 checkerboard of red [1,0,0,1] and blue [0,0,1,1]
        let mut pixels = Vec::with_capacity(16);
        for y in 0..4 {
            for x in 0..4 {
                if (x + y) % 2 == 0 {
                    pixels.push([1.0, 0.0, 0.0, 1.0]);
                } else {
                    pixels.push([0.0, 0.0, 1.0, 1.0]);
                }
            }
        }
        let mut tex = MipTexture::new(MipLevel::new(4, 4, pixels));
        assert_eq!(tex.level_count(), 1);
        tex.generate_mipmaps();
        // 4x4 -> 2x2 -> 1x1
        assert_eq!(tex.level_count(), 3);
        assert_eq!((tex.level(0).unwrap().width, tex.level(0).unwrap().height), (4, 4));
        assert_eq!((tex.level(1).unwrap().width, tex.level(1).unwrap().height), (2, 2));
        assert_eq!((tex.level(2).unwrap().width, tex.level(2).unwrap().height), (1, 1));

        // Every 2x2 block of the checkerboard has 2 red + 2 blue = [0.5, 0.0, 0.5, 1.0].
        for &px in &tex.level(1).unwrap().rgba {
            assert!(approx4(px, [0.5, 0.0, 0.5, 1.0], 1e-5));
        }
        assert!(approx4(tex.level(2).unwrap().rgba[0], [0.5, 0.0, 0.5, 1.0], 1e-5));

        // Trilinear blend between level 0 (exact red texel center at u=0.125, v=0.125)
        // and level 1 ([0.5, 0.0, 0.5, 1.0]) at lod = 0.5 -> [0.75, 0.0, 0.25, 1.0].
        let tri = tex.sample_lod(0.125, 0.125, 0.5);
        assert!(approx4(tri, [0.75, 0.0, 0.25, 1.0], 1e-5));
    }

    #[test]
    fn mipmap_npot_downsample_terminates_at_1x1() {
        let base = MipLevel::solid(5, 3, [0.25, 0.5, 0.75, 1.0]);
        let mut tex = MipTexture::new(base);
        tex.generate_mipmaps();
        // 5x3 -> 2x1 -> 1x1
        assert_eq!(tex.level_count(), 3);
        assert_eq!((tex.level(1).unwrap().width, tex.level(1).unwrap().height), (2, 1));
        assert_eq!((tex.level(2).unwrap().width, tex.level(2).unwrap().height), (1, 1));
        assert!(approx4(
            tex.sample_trilinear(0.5, 0.5, 1.5),
            [0.25, 0.5, 0.75, 1.0],
            1e-5
        ));
    }

    // ---- CubeMap Sampler Tests ----

    #[test]
    fn cubemap_six_face_direction_lookup_and_ibl_lod() {
        let colors = [
            [1.0, 0.0, 0.0, 1.0], // +X: red
            [0.0, 1.0, 0.0, 1.0], // -X: green
            [0.0, 0.0, 1.0, 1.0], // +Y: blue
            [1.0, 1.0, 0.0, 1.0], // -Y: yellow
            [1.0, 0.0, 1.0, 1.0], // +Z: magenta
            [0.0, 1.0, 1.0, 1.0], // -Z: cyan
        ];
        let mut cube = CubeMapTexture::from_solid_faces(4, colors);
        cube.generate_mipmaps();
        assert_eq!(cube.face(CubeFace::PositiveX).level_count(), 3);

        assert!(approx4(cube.sample_cubemap([1.0, 0.1, -0.2]), colors[0], 1e-5));
        assert!(approx4(cube.sample_cubemap([-1.0, 0.0, 0.0]), colors[1], 1e-5));
        assert!(approx4(cube.sample_cubemap([0.0, 1.0, 0.0]), colors[2], 1e-5));
        assert!(approx4(cube.sample_cubemap([0.0, -1.0, 0.0]), colors[3], 1e-5));
        assert!(approx4(cube.sample_cubemap([0.0, 0.0, 1.0]), colors[4], 1e-5));
        assert!(approx4(cube.sample_cubemap([0.0, 0.0, -1.0]), colors[5], 1e-5));

        // Explicit LOD lookup (IBL roughness) works cleanly across all faces.
        assert!(approx4(cube.sample_cubemap_lod([0.0, 1.0, 0.0], 1.5), colors[2], 1e-5));

        // Zero direction does not produce NaN.
        let z = cube.sample_cubemap([0.0, 0.0, 0.0]);
        assert!(z.iter().all(|c| c.is_finite()));

        // GL target conversion
        assert_eq!(CubeFace::from_gl_target(TEXTURE_CUBE_MAP_POSITIVE_X), Some(CubeFace::PositiveX));
        assert_eq!(CubeFace::from_gl_target(TEXTURE_CUBE_MAP_POSITIVE_X + 5), Some(CubeFace::NegativeZ));
        assert_eq!(CubeFace::from_gl_target(TEXTURE_CUBE_MAP_POSITIVE_X + 6), None);
    }

    #[test]
    fn wrap_modes_and_rgba8_upload() {
        assert_eq!(WrapMode::Repeat.wrap(-1, 4), 3);
        assert_eq!(WrapMode::Repeat.wrap(5, 4), 1);
        assert_eq!(WrapMode::ClampToEdge.wrap(-3, 4), 0);
        assert_eq!(WrapMode::ClampToEdge.wrap(9, 4), 3);
        assert_eq!(WrapMode::MirroredRepeat.wrap(4, 4), 3);
        assert_eq!(WrapMode::MirroredRepeat.wrap(7, 4), 0);

        // 2x1 RGBA8 texture: left = red, right = green
        let bytes: [u8; 8] = [255, 0, 0, 255, 0, 255, 0, 255];
        let mut tex = MipTexture::from_rgba8(2, 1, &bytes);
        tex.wrap_s = WrapMode::ClampToEdge;
        tex.wrap_t = WrapMode::ClampToEdge;
        tex.generate_mipmaps();
        assert_eq!(tex.level_count(), 2);
        // Bilinear at u = 0.5 averages red and green equally.
        assert!(approx4(tex.sample_bilinear(0.5, 0.5, 0), [0.5, 0.5, 0.0, 1.0], 1e-5));
        // Level 1 (1x1) is the 2x2 box average of red and green.
        assert!(approx4(tex.level(1).unwrap().rgba[0], [0.5, 0.5, 0.0, 1.0], 1e-5));
    }

    #[test]
    fn vao_integer_attribute_pointer() {
        let mut table = VertexArrayTable::new();
        let vao = table.create_vertex_array();
        assert!(table.bind_vertex_array(vao));
        assert!(table.enable_vertex_attrib_array(4));
        assert!(table.vertex_attrib_ipointer(4, 77, 2, UNSIGNED_SHORT, 0, 12));
        let attr = table.active().attribs[4];
        assert!(attr.integer);
        assert!(!attr.normalized);
        assert_eq!(attr.effective_stride(), 4);
        assert_eq!(attr.offset, 12);
    }

    #[test]
    fn cubemap_uv_gradient_orientation() {
        // +X face: sc = -z, tc = -y. At dir = [1.0, -0.5, -0.5]:
        // u = 0.5 * (0.5 + 1.0) = 0.75, v = 0.5 * (0.5 + 1.0) = 0.75.
        let (face, u, v) = CubeMapTexture::direction_to_face_uv([1.0, -0.5, -0.5]);
        assert_eq!(face, CubeFace::PositiveX);
        assert!(approx(u, 0.75, 1e-5));
        assert!(approx(v, 0.75, 1e-5));

        // +Y face: sc = x, tc = z. At dir = [-0.5, 1.0, 0.5]:
        // u = 0.25, v = 0.75.
        let (face, u, v) = CubeMapTexture::direction_to_face_uv([-0.5, 1.0, 0.5]);
        assert_eq!(face, CubeFace::PositiveY);
        assert!(approx(u, 0.25, 1e-5));
        assert!(approx(v, 0.75, 1e-5));
    }
}
