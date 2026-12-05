// SPDX-License-Identifier: GPL-3.0-only
//! WebGPU Compute & Render-Bundle Engine (`no_std` + `alloc`).
//!
//! Provides WebGPU-spec core primitives for Kaleidoscope's GPU backend:
//! - [`BindGroupLayout`] & [`BindGroup`]: resource binding declarations
//!   (`UniformBuffer`, `StorageBuffer { read_only }`, `Texture2D`, `Sampler`)
//!   with strict binding-number, resource-kind, buffer-alignment, and
//!   shader-stage visibility (`ShaderStage::{Vertex, Fragment, Compute}`)
//!   validation.
//! - [`ComputePass`] & [`BarrierTracker`]: compute dispatch recording
//!   (`dispatch_workgroups(x, y, z)`) with WebGPU workgroup-count bounds
//!   (`<= 65535` per axis), intra-dispatch writable storage-buffer aliasing
//!   detection, and inter-dispatch RAW / WAR / WAW memory barrier tracking.
//! - [`RenderBundleEncoder`] -> immutable [`RenderBundle`]: pre-validated,
//!   reusable command bundles (`SetPipeline`, `SetBindGroup`,
//!   `SetVertexBuffer`, `SetIndexBuffer`, `Draw`, `DrawIndexed`,
//!   `DrawInstanced`, `DrawIndexedInstanced`) for low-overhead Three.js /
//!   WebGPU replay across frames.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;
use core::ops::{BitAnd, BitOr};

/// Maximum bind group slots per pipeline (WebGPU default `maxBindGroups`).
pub const MAX_BIND_GROUPS: usize = 4;
/// Maximum bindings per bind group (WebGPU default `maxBindingsPerBindGroup`).
pub const MAX_BINDINGS_PER_GROUP: usize = 1000;
/// Maximum workgroups dispatched along any single axis (`maxComputeWorkgroupsPerDimension`).
pub const MAX_COMPUTE_WORKGROUPS_PER_DIMENSION: u32 = 65_535;
/// Maximum vertex buffer slots per render bundle (`maxVertexBuffers`).
pub const MAX_VERTEX_BUFFERS: usize = 8;
/// Required byte alignment for uniform buffer binding offsets (`minUniformBufferOffsetAlignment`).
pub const MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT: u64 = 256;
/// Required byte alignment for storage buffer binding offsets (`minStorageBufferOffsetAlignment`).
pub const MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT: u64 = 256;
/// Maximum uniform buffer binding size in bytes (`maxUniformBufferBindingSize`).
pub const MAX_UNIFORM_BUFFER_BINDING_SIZE: u64 = 65_536;
/// Maximum storage buffer binding size in bytes (`maxStorageBufferBindingSize`, 128 MiB).
pub const MAX_STORAGE_BUFFER_BINDING_SIZE: u64 = 128 * 1024 * 1024;

// ============================================================================
// 1. Shader Stages, Buffer Usages, and Errors
// ============================================================================

/// Individual WebGPU shader stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderStage {
    Vertex,
    Fragment,
    Compute,
}

impl ShaderStage {
    /// Returns the bitmask flag for this shader stage.
    pub const fn flag(self) -> ShaderStageFlags {
        match self {
            ShaderStage::Vertex => ShaderStageFlags::VERTEX,
            ShaderStage::Fragment => ShaderStageFlags::FRAGMENT,
            ShaderStage::Compute => ShaderStageFlags::COMPUTE,
        }
    }
}

/// Bitmask of WebGPU shader stages (`GPUShaderStageFlags`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ShaderStageFlags(u8);

impl ShaderStageFlags {
    pub const EMPTY: Self = Self(0);
    pub const VERTEX: Self = Self(1 << 0);
    pub const FRAGMENT: Self = Self(1 << 1);
    pub const COMPUTE: Self = Self(1 << 2);
    pub const VERTEX_FRAGMENT: Self = Self((1 << 0) | (1 << 1));
    pub const ALL: Self = Self((1 << 0) | (1 << 1) | (1 << 2));

    /// Constructs a flag set containing a single [`ShaderStage`].
    pub const fn from_stage(stage: ShaderStage) -> Self {
        stage.flag()
    }

    /// Returns `true` when no shader stages are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if `stage` is enabled in this visibility mask.
    pub const fn contains(self, stage: ShaderStage) -> bool {
        (self.0 & stage.flag().0) != 0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    pub const fn contains_all(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if `self` and `other` share at least one stage.
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns the union of two stage masks.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns the raw bit representation.
    pub const fn bits(self) -> u8 {
        self.0
    }
}

impl From<ShaderStage> for ShaderStageFlags {
    fn from(stage: ShaderStage) -> Self {
        stage.flag()
    }
}

impl BitOr for ShaderStageFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOr<ShaderStage> for ShaderStageFlags {
    type Output = Self;
    fn bitor(self, rhs: ShaderStage) -> Self {
        Self(self.0 | rhs.flag().0)
    }
}

impl BitOr for ShaderStage {
    type Output = ShaderStageFlags;
    fn bitor(self, rhs: Self) -> ShaderStageFlags {
        ShaderStageFlags(self.flag().0 | rhs.flag().0)
    }
}

impl BitAnd for ShaderStageFlags {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// Bitmask of WebGPU buffer usage flags (`GPUBufferUsageFlags`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BufferUsage(u32);

impl BufferUsage {
    pub const EMPTY: Self = Self(0);
    pub const COPY_SRC: Self = Self(1 << 0);
    pub const COPY_DST: Self = Self(1 << 1);
    pub const INDEX: Self = Self(1 << 2);
    pub const VERTEX: Self = Self(1 << 3);
    pub const UNIFORM: Self = Self(1 << 4);
    pub const STORAGE: Self = Self(1 << 5);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
}

impl BitOr for BufferUsage {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Axis identifier for compute workgroup dispatch validation errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkgroupAxis {
    X,
    Y,
    Z,
}

/// Validation and execution errors for WebGPU compute and render-bundle operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebGpuError {
    /// Object ID `0` is reserved and invalid.
    InvalidObjectId,
    /// Two entries in a bind group or layout declared the same `@binding(n)`.
    DuplicateBinding { binding: u32 },
    /// A bind group layout entry had no shader stage visibility bits set.
    EmptyVisibility { binding: u32 },
    /// WebGPU forbids writable storage buffers (`read_only: false`) in the vertex stage.
    WritableStorageInVertexStage { binding: u32 },
    /// Layout exceeded [`MAX_BINDINGS_PER_GROUP`].
    TooManyBindings { count: usize, max: usize },
    /// A required binding from the layout was omitted in `BindGroup::new`.
    MissingBinding { binding: u32 },
    /// `BindGroup::new` supplied a binding not present in the layout.
    UnexpectedBinding { binding: u32 },
    /// Bound resource kind does not match the layout's [`BindingType`].
    ResourceTypeMismatch { binding: u32, expected: BindingType },
    /// Buffer lacks the required `UNIFORM` or `STORAGE` usage flag.
    InvalidBufferUsage { binding: u32, buffer_id: u32 },
    /// Resource handle ID (`buffer_id`, `texture_id`, or `sampler_id`) was `0`.
    InvalidResourceId { binding: u32 },
    /// Buffer binding offset did not satisfy the WebGPU alignment requirement.
    BufferOffsetUnaligned { binding: u32, offset: u64, alignment: u64 },
    /// Buffer binding size was zero.
    BufferSizeZero { binding: u32 },
    /// Buffer binding size was smaller than the layout's `min_binding_size`.
    BufferSizeTooSmall { binding: u32, size: u64, min_size: u64 },
    /// Buffer binding size exceeded the WebGPU maximum for its binding type.
    BufferSizeTooLarge { binding: u32, size: u64, max_size: u64 },
    /// Storage buffer binding size must be a multiple of 4 bytes.
    BufferSizeUnaligned { binding: u32, size: u64, alignment: u64 },
    /// Bind group index exceeded [`MAX_BIND_GROUPS`].
    InvalidGroupIndex { group_index: u32, max: usize },
    /// Bind group layout did not match the pipeline's expected layout at `group_index`.
    BindGroupLayoutMismatch { group_index: u32, expected_layout: u32, actual_layout: u32 },
    /// Pipeline requires a bind group at `group_index` that has not been bound.
    MissingBindGroup { group_index: u32 },
    /// Attempted to access a binding from a shader stage outside its visibility mask.
    BindingNotVisibleToStage { group_index: u32, binding: u32, stage: ShaderStage },
    /// Compute dispatch or render draw attempted with no active pipeline.
    NoPipelineBound,
    /// Indexed draw attempted with no bound index buffer.
    NoIndexBufferBound,
    /// Compute dispatch workgroup count exceeded [`MAX_COMPUTE_WORKGROUPS_PER_DIMENSION`].
    WorkgroupCountExceeded { axis: WorkgroupAxis, count: u32, max: u32 },
    /// Compute pipeline declared a zero workgroup dimension or too many invocations.
    InvalidWorkgroupSize { workgroup_size: [u32; 3] },
    /// Same storage buffer bound writable and aliased with another binding in one dispatch.
    StorageBufferAliasingHazard { buffer_id: u32 },
    /// Vertex buffer slot exceeded [`MAX_VERTEX_BUFFERS`].
    InvalidVertexSlot { slot: u32, max: usize },
    /// Vertex or index buffer offset did not meet alignment requirements.
    InvalidBufferOffset { offset: u64, alignment: u64 },
    /// Render bundle descriptor sample count must be 1 or 4.
    InvalidSampleCount { sample_count: u32 },
    /// Render bundle descriptor must specify at least one color or depth/stencil attachment.
    EmptyAttachments,
    /// Render bundle descriptor does not match the target render pass attachments.
    BundleDescriptorMismatch,
    /// Dynamic offset count did not match the layout's dynamic-offset bindings.
    DynamicOffsetCountMismatch { expected: usize, actual: usize },
    /// Dynamic offset was not aligned to 256 bytes.
    DynamicOffsetUnaligned { offset: u32, alignment: u32 },
}

impl fmt::Display for WebGpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

// ============================================================================
// 2. BindGroupLayout & BindGroup
// ============================================================================

/// WebGPU resource binding type for a [`BindGroupLayoutEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingType {
    /// Read-only uniform buffer (`var<uniform>`).
    UniformBuffer,
    /// Storage buffer (`var<storage, read>` or `var<storage, read_write>`).
    StorageBuffer { read_only: bool },
    /// Sampled 2D texture (`texture_2d<f32>`).
    Texture2D,
    /// Texture sampler (`sampler`).
    Sampler,
}

/// Single entry inside a [`BindGroupLayout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindGroupLayoutEntry {
    /// `@binding(n)` slot index.
    pub binding: u32,
    /// Shader stages permitted to access this binding.
    pub visibility: ShaderStageFlags,
    /// Expected resource type.
    pub ty: BindingType,
    /// Optional minimum buffer binding size in bytes (`0` = unconstrained).
    pub min_binding_size: u64,
    /// Whether this buffer binding expects a dynamic offset at `set_bind_group`.
    pub has_dynamic_offset: bool,
}

impl BindGroupLayoutEntry {
    /// Creates a new layout entry with default `min_binding_size = 0` and no dynamic offset.
    pub fn new(binding: u32, visibility: impl Into<ShaderStageFlags>, ty: BindingType) -> Self {
        Self {
            binding,
            visibility: visibility.into(),
            ty,
            min_binding_size: 0,
            has_dynamic_offset: false,
        }
    }

    /// Sets `min_binding_size` in bytes.
    pub const fn with_min_binding_size(mut self, min_binding_size: u64) -> Self {
        self.min_binding_size = min_binding_size;
        self
    }

    /// Enables or disables dynamic offset for a buffer binding.
    pub const fn with_dynamic_offset(mut self, has_dynamic_offset: bool) -> Self {
        self.has_dynamic_offset = has_dynamic_offset;
        self
    }
}

/// Validated WebGPU `GPUBindGroupLayout`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindGroupLayout {
    id: u32,
    entries: Vec<BindGroupLayoutEntry>,
}

impl BindGroupLayout {
    /// Validates and constructs a [`BindGroupLayout`].
    ///
    /// Enforces WebGPU spec rules:
    /// - `id` must be non-zero.
    /// - Entry count must not exceed [`MAX_BINDINGS_PER_GROUP`].
    /// - No duplicate `binding` indices.
    /// - Every entry must have non-empty `visibility`.
    /// - Writable storage buffers (`StorageBuffer { read_only: false }`) are forbidden
    ///   in [`ShaderStage::Vertex`].
    /// - `has_dynamic_offset` is only valid on buffer bindings.
    pub fn new(id: u32, mut entries: Vec<BindGroupLayoutEntry>) -> Result<Self, WebGpuError> {
        if id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        if entries.len() > MAX_BINDINGS_PER_GROUP {
            return Err(WebGpuError::TooManyBindings {
                count: entries.len(),
                max: MAX_BINDINGS_PER_GROUP,
            });
        }
        entries.sort_by_key(|e| e.binding);
        for (idx, entry) in entries.iter().enumerate() {
            if idx > 0 && entries[idx - 1].binding == entry.binding {
                return Err(WebGpuError::DuplicateBinding {
                    binding: entry.binding,
                });
            }
            if entry.visibility.is_empty() {
                return Err(WebGpuError::EmptyVisibility {
                    binding: entry.binding,
                });
            }
            if matches!(entry.ty, BindingType::StorageBuffer { read_only: false })
                && entry.visibility.contains(ShaderStage::Vertex)
            {
                return Err(WebGpuError::WritableStorageInVertexStage {
                    binding: entry.binding,
                });
            }
            if entry.has_dynamic_offset
                && !matches!(
                    entry.ty,
                    BindingType::UniformBuffer | BindingType::StorageBuffer { .. }
                )
            {
                return Err(WebGpuError::ResourceTypeMismatch {
                    binding: entry.binding,
                    expected: entry.ty,
                });
            }
        }
        Ok(Self { id, entries })
    }

    /// Returns this layout's unique ID.
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// Returns all entries sorted by binding index.
    pub fn entries(&self) -> &[BindGroupLayoutEntry] {
        &self.entries
    }

    /// Looks up a layout entry by `@binding(n)`.
    pub fn entry(&self, binding: u32) -> Option<&BindGroupLayoutEntry> {
        self.entries
            .binary_search_by_key(&binding, |e| e.binding)
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Returns `true` if `binding` exists in this layout and is visible to `stage`.
    pub fn is_visible_to(&self, binding: u32, stage: ShaderStage) -> bool {
        self.entry(binding)
            .is_some_and(|e| e.visibility.contains(stage))
    }

    /// Returns the number of entries with `has_dynamic_offset == true`.
    pub fn dynamic_offset_count(&self) -> usize {
        self.entries.iter().filter(|e| e.has_dynamic_offset).count()
    }

    /// Returns `true` if `other` has identical binding definitions (ignoring layout ID).
    pub fn structurally_compatible(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

/// Concrete GPU resource bound to a [`BindGroupEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingResource {
    /// A slice of a GPU buffer.
    Buffer {
        buffer_id: u32,
        offset: u64,
        size: u64,
        usage: BufferUsage,
    },
    /// A 2D texture handle.
    Texture2D { texture_id: u32 },
    /// A sampler handle.
    Sampler { sampler_id: u32 },
}

/// Single resource binding inside a [`BindGroup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindGroupEntry {
    pub binding: u32,
    pub resource: BindingResource,
}

/// Validated WebGPU `GPUBindGroup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindGroup {
    id: u32,
    layout: BindGroupLayout,
    entries: Vec<BindGroupEntry>,
}

impl BindGroup {
    /// Creates a [`BindGroup`] validated strictly against `layout`.
    ///
    /// Checks:
    /// - `id` is non-zero.
    /// - Exact 1-to-1 match of binding indices with `layout` (no duplicates, missing, or extra).
    /// - Resource kind matches layout [`BindingType`].
    /// - Non-zero resource handle IDs.
    /// - Buffer usage flags (`UNIFORM` / `STORAGE`), 256-byte offset alignment, non-zero size,
    ///   4-byte storage size alignment, `min_binding_size`, and WebGPU max binding size.
    pub fn new(
        id: u32,
        layout: BindGroupLayout,
        mut entries: Vec<BindGroupEntry>,
    ) -> Result<Self, WebGpuError> {
        if id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        entries.sort_by_key(|e| e.binding);
        for idx in 1..entries.len() {
            if entries[idx - 1].binding == entries[idx].binding {
                return Err(WebGpuError::DuplicateBinding {
                    binding: entries[idx].binding,
                });
            }
        }

        // Verify every supplied entry exists in layout and matches its specification.
        for entry in &entries {
            let Some(layout_entry) = layout.entry(entry.binding) else {
                return Err(WebGpuError::UnexpectedBinding {
                    binding: entry.binding,
                });
            };
            validate_binding_resource(layout_entry, &entry.resource)?;
        }

        // Verify every layout entry was supplied.
        for layout_entry in layout.entries() {
            if entries
                .binary_search_by_key(&layout_entry.binding, |e| e.binding)
                .is_err()
            {
                return Err(WebGpuError::MissingBinding {
                    binding: layout_entry.binding,
                });
            }
        }

        Ok(Self {
            id,
            layout,
            entries,
        })
    }

    /// Returns this bind group's ID.
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// Returns this bind group's layout.
    pub fn layout(&self) -> &BindGroupLayout {
        &self.layout
    }

    /// Returns all entries sorted by binding index.
    pub fn entries(&self) -> &[BindGroupEntry] {
        &self.entries
    }

    /// Looks up a bound resource by `@binding(n)`.
    pub fn entry(&self, binding: u32) -> Option<&BindGroupEntry> {
        self.entries
            .binary_search_by_key(&binding, |e| e.binding)
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Validates that a specific `binding` is visible to `stage`.
    pub fn validate_stage_access(
        &self,
        group_index: u32,
        binding: u32,
        stage: ShaderStage,
    ) -> Result<&BindGroupEntry, WebGpuError> {
        let Some(layout_entry) = self.layout.entry(binding) else {
            return Err(WebGpuError::MissingBinding { binding });
        };
        if !layout_entry.visibility.contains(stage) {
            return Err(WebGpuError::BindingNotVisibleToStage {
                group_index,
                binding,
                stage,
            });
        }
        self.entry(binding)
            .ok_or(WebGpuError::MissingBinding { binding })
    }
}

fn validate_binding_resource(
    layout_entry: &BindGroupLayoutEntry,
    resource: &BindingResource,
) -> Result<(), WebGpuError> {
    let binding = layout_entry.binding;
    match (layout_entry.ty, resource) {
        (
            BindingType::UniformBuffer,
            BindingResource::Buffer {
                buffer_id,
                offset,
                size,
                usage,
            },
        ) => {
            if *buffer_id == 0 {
                return Err(WebGpuError::InvalidResourceId { binding });
            }
            if !usage.contains(BufferUsage::UNIFORM) {
                return Err(WebGpuError::InvalidBufferUsage {
                    binding,
                    buffer_id: *buffer_id,
                });
            }
            if *offset % MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT != 0 {
                return Err(WebGpuError::BufferOffsetUnaligned {
                    binding,
                    offset: *offset,
                    alignment: MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT,
                });
            }
            if *size == 0 {
                return Err(WebGpuError::BufferSizeZero { binding });
            }
            if *size < layout_entry.min_binding_size {
                return Err(WebGpuError::BufferSizeTooSmall {
                    binding,
                    size: *size,
                    min_size: layout_entry.min_binding_size,
                });
            }
            if *size > MAX_UNIFORM_BUFFER_BINDING_SIZE {
                return Err(WebGpuError::BufferSizeTooLarge {
                    binding,
                    size: *size,
                    max_size: MAX_UNIFORM_BUFFER_BINDING_SIZE,
                });
            }
            Ok(())
        }
        (
            BindingType::StorageBuffer { .. },
            BindingResource::Buffer {
                buffer_id,
                offset,
                size,
                usage,
            },
        ) => {
            if *buffer_id == 0 {
                return Err(WebGpuError::InvalidResourceId { binding });
            }
            if !usage.contains(BufferUsage::STORAGE) {
                return Err(WebGpuError::InvalidBufferUsage {
                    binding,
                    buffer_id: *buffer_id,
                });
            }
            if *offset % MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT != 0 {
                return Err(WebGpuError::BufferOffsetUnaligned {
                    binding,
                    offset: *offset,
                    alignment: MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT,
                });
            }
            if *size == 0 {
                return Err(WebGpuError::BufferSizeZero { binding });
            }
            if *size % 4 != 0 {
                return Err(WebGpuError::BufferSizeUnaligned {
                    binding,
                    size: *size,
                    alignment: 4,
                });
            }
            if *size < layout_entry.min_binding_size {
                return Err(WebGpuError::BufferSizeTooSmall {
                    binding,
                    size: *size,
                    min_size: layout_entry.min_binding_size,
                });
            }
            if *size > MAX_STORAGE_BUFFER_BINDING_SIZE {
                return Err(WebGpuError::BufferSizeTooLarge {
                    binding,
                    size: *size,
                    max_size: MAX_STORAGE_BUFFER_BINDING_SIZE,
                });
            }
            Ok(())
        }
        (BindingType::Texture2D, BindingResource::Texture2D { texture_id }) => {
            if *texture_id == 0 {
                return Err(WebGpuError::InvalidResourceId { binding });
            }
            Ok(())
        }
        (BindingType::Sampler, BindingResource::Sampler { sampler_id }) => {
            if *sampler_id == 0 {
                return Err(WebGpuError::InvalidResourceId { binding });
            }
            Ok(())
        }
        _ => Err(WebGpuError::ResourceTypeMismatch {
            binding,
            expected: layout_entry.ty,
        }),
    }
}

// ============================================================================
// 3. BarrierTracker & ComputePass
// ============================================================================

/// How a compute dispatch accesses a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferAccess {
    /// Read-only access (uniform buffer or read-only storage buffer).
    Read,
    /// Read-write access (writable storage buffer).
    Write,
}

/// Memory dependency hazard between two compute dispatches on the same buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HazardKind {
    /// Prior dispatch wrote; current dispatch reads.
    ReadAfterWrite,
    /// Prior dispatch read; current dispatch writes.
    WriteAfterRead,
    /// Prior dispatch wrote; current dispatch writes.
    WriteAfterWrite,
}

/// Memory barrier emitted by [`BarrierTracker`] before a dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBarrier {
    pub dispatch_index: usize,
    pub buffer_id: u32,
    pub kind: HazardKind,
}

/// Tracks storage/uniform buffer read/write hazards across compute dispatches
/// and emits memory barriers whenever RAW, WAR, or WAW dependencies occur.
///
/// Also enforces WebGPU's exclusive-writer rule within a single dispatch:
/// binding the same buffer as writable storage alongside any other binding
/// (read or write) in the same dispatch is rejected with
/// [`WebGpuError::StorageBufferAliasingHazard`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarrierTracker {
    last_access: BTreeMap<u32, BufferAccess>,
    barriers: Vec<MemoryBarrier>,
}

impl BarrierTracker {
    /// Creates an empty [`BarrierTracker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates intra-dispatch aliasing and records inter-dispatch barriers for
    /// all `(buffer_id, BufferAccess)` pairs used by `dispatch_index`.
    pub fn record_dispatch(
        &mut self,
        dispatch_index: usize,
        accesses: &[(u32, BufferAccess)],
    ) -> Result<Vec<MemoryBarrier>, WebGpuError> {
        // Phase 1: check intra-dispatch aliasing without mutating tracker state.
        let mut seen: BTreeMap<u32, (BufferAccess, usize)> = BTreeMap::new();
        for &(buffer_id, access) in accesses {
            match seen.get_mut(&buffer_id) {
                Some((prev, count)) => {
                    *count += 1;
                    if *prev == BufferAccess::Write || access == BufferAccess::Write {
                        return Err(WebGpuError::StorageBufferAliasingHazard { buffer_id });
                    }
                }
                None => {
                    seen.insert(buffer_id, (access, 1));
                }
            }
        }

        // Phase 2: detect inter-dispatch hazards (RAW, WAR, WAW) and update state.
        let mut emitted = Vec::new();
        for (buffer_id, (access, _)) in seen {
            if let Some(&prev) = self.last_access.get(&buffer_id) {
                let hazard = match (prev, access) {
                    (BufferAccess::Write, BufferAccess::Read) => Some(HazardKind::ReadAfterWrite),
                    (BufferAccess::Read, BufferAccess::Write) => Some(HazardKind::WriteAfterRead),
                    (BufferAccess::Write, BufferAccess::Write) => Some(HazardKind::WriteAfterWrite),
                    (BufferAccess::Read, BufferAccess::Read) => None,
                };
                if let Some(kind) = hazard {
                    let barrier = MemoryBarrier {
                        dispatch_index,
                        buffer_id,
                        kind,
                    };
                    self.barriers.push(barrier);
                    emitted.push(barrier);
                }
            }
            self.last_access.insert(buffer_id, access);
        }

        Ok(emitted)
    }

    /// Returns all memory barriers emitted so far.
    pub fn barriers(&self) -> &[MemoryBarrier] {
        &self.barriers
    }

    /// Returns the most recent access kind recorded for `buffer_id`.
    pub fn last_access(&self, buffer_id: u32) -> Option<BufferAccess> {
        self.last_access.get(&buffer_id).copied()
    }

    /// Resets tracked buffer states and clears emitted barriers.
    pub fn reset(&mut self) {
        self.last_access.clear();
        self.barriers.clear();
    }
}

/// Metadata for a WebGPU compute pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputePipeline {
    id: u32,
    workgroup_size: [u32; 3],
    bind_group_layouts: Vec<BindGroupLayout>,
}

impl ComputePipeline {
    /// Creates a validated [`ComputePipeline`].
    ///
    /// Enforces non-zero pipeline ID, non-zero workgroup dimensions with
    /// `x * y * z <= 256` (WebGPU default `maxComputeInvocationsPerWorkgroup`),
    /// and at most [`MAX_BIND_GROUPS`] bind group layouts.
    pub fn new(
        id: u32,
        workgroup_size: [u32; 3],
        bind_group_layouts: Vec<BindGroupLayout>,
    ) -> Result<Self, WebGpuError> {
        if id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        let [wx, wy, wz] = workgroup_size;
        let total = wx
            .checked_mul(wy)
            .and_then(|v| v.checked_mul(wz))
            .unwrap_or(u32::MAX);
        if wx == 0 || wy == 0 || wz == 0 || total > 256 {
            return Err(WebGpuError::InvalidWorkgroupSize { workgroup_size });
        }
        if bind_group_layouts.len() > MAX_BIND_GROUPS {
            return Err(WebGpuError::InvalidGroupIndex {
                group_index: bind_group_layouts.len() as u32,
                max: MAX_BIND_GROUPS,
            });
        }
        Ok(Self {
            id,
            workgroup_size,
            bind_group_layouts,
        })
    }

    pub const fn id(&self) -> u32 {
        self.id
    }

    pub const fn workgroup_size(&self) -> [u32; 3] {
        self.workgroup_size
    }

    pub fn bind_group_layouts(&self) -> &[BindGroupLayout] {
        &self.bind_group_layouts
    }
}

/// Recorded result of a single `ComputePass::dispatch_workgroups` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchRecord {
    pub dispatch_index: usize,
    pub pipeline_id: u32,
    pub workgroups: [u32; 3],
    pub total_workgroups: u64,
    pub barriers_emitted: Vec<MemoryBarrier>,
}

/// Summary returned when finishing a [`ComputePass`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputePassSummary {
    pub dispatches: Vec<DispatchRecord>,
    pub barriers: Vec<MemoryBarrier>,
}

/// WebGPU `GPUComputePassEncoder` with workgroup bounds and storage-buffer
/// hazard/barrier tracking.
#[derive(Clone, Debug, Default)]
pub struct ComputePass {
    pipeline: Option<ComputePipeline>,
    bind_groups: [Option<BindGroup>; MAX_BIND_GROUPS],
    barriers: BarrierTracker,
    dispatches: Vec<DispatchRecord>,
}

impl ComputePass {
    /// Begins a new compute pass.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the active compute pipeline.
    pub fn set_pipeline(&mut self, pipeline: ComputePipeline) {
        self.pipeline = Some(pipeline);
    }

    /// Binds a [`BindGroup`] to slot `group_index` (`0..MAX_BIND_GROUPS`).
    pub fn set_bind_group(
        &mut self,
        group_index: u32,
        bind_group: BindGroup,
    ) -> Result<(), WebGpuError> {
        let idx = group_index as usize;
        if idx >= MAX_BIND_GROUPS {
            return Err(WebGpuError::InvalidGroupIndex {
                group_index,
                max: MAX_BIND_GROUPS,
            });
        }
        self.bind_groups[idx] = Some(bind_group);
        Ok(())
    }

    /// Dispatches `(x, y, z)` compute workgroups.
    ///
    /// Enforces:
    /// - An active compute pipeline is bound.
    /// - `x`, `y`, `z` are each `<= 65535` ([`MAX_COMPUTE_WORKGROUPS_PER_DIMENSION`]).
    /// - All bind groups required by the active pipeline are bound and compatible
    ///   with the pipeline's [`BindGroupLayout`]s.
    /// - Storage/uniform buffers visible to [`ShaderStage::Compute`] have no
    ///   intra-dispatch aliasing hazards, and inter-dispatch RAW/WAR/WAW barriers
    ///   are recorded in [`BarrierTracker`].
    /// - Per WebGPU spec, a dispatch where any of `x`, `y`, `z` is `0` is validated
    ///   as a no-op (emits no barriers).
    pub fn dispatch_workgroups(
        &mut self,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<DispatchRecord, WebGpuError> {
        let Some(pipeline) = self.pipeline.as_ref() else {
            return Err(WebGpuError::NoPipelineBound);
        };

        if x > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION {
            return Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::X,
                count: x,
                max: MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
            });
        }
        if y > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION {
            return Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::Y,
                count: y,
                max: MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
            });
        }
        if z > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION {
            return Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::Z,
                count: z,
                max: MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
            });
        }

        // Validate pipeline bind group layouts and collect compute-visible buffer accesses.
        let mut accesses: Vec<(u32, BufferAccess)> = Vec::new();
        for (group_idx, expected_layout) in pipeline.bind_group_layouts().iter().enumerate() {
            let Some(bg) = self.bind_groups[group_idx].as_ref() else {
                return Err(WebGpuError::MissingBindGroup {
                    group_index: group_idx as u32,
                });
            };
            if !expected_layout.structurally_compatible(bg.layout()) {
                return Err(WebGpuError::BindGroupLayoutMismatch {
                    group_index: group_idx as u32,
                    expected_layout: expected_layout.id(),
                    actual_layout: bg.layout().id(),
                });
            }
            for layout_entry in bg.layout().entries() {
                if !layout_entry.visibility.contains(ShaderStage::Compute) {
                    continue;
                }
                if let Some(bound) = bg.entry(layout_entry.binding) {
                    if let BindingResource::Buffer { buffer_id, .. } = bound.resource {
                        let access = match layout_entry.ty {
                            BindingType::UniformBuffer
                            | BindingType::StorageBuffer { read_only: true } => BufferAccess::Read,
                            BindingType::StorageBuffer { read_only: false } => BufferAccess::Write,
                            BindingType::Texture2D | BindingType::Sampler => continue,
                        };
                        accesses.push((buffer_id, access));
                    }
                }
            }
        }

        let dispatch_index = self.dispatches.len();
        let total_workgroups = (x as u64) * (y as u64) * (z as u64);

        let barriers_emitted = if total_workgroups == 0 {
            Vec::new()
        } else {
            self.barriers.record_dispatch(dispatch_index, &accesses)?
        };

        let record = DispatchRecord {
            dispatch_index,
            pipeline_id: pipeline.id(),
            workgroups: [x, y, z],
            total_workgroups,
            barriers_emitted,
        };
        self.dispatches.push(record.clone());
        Ok(record)
    }

    /// Returns a reference to the pass's [`BarrierTracker`].
    pub fn barrier_tracker(&self) -> &BarrierTracker {
        &self.barriers
    }

    /// Returns all dispatches recorded in this pass.
    pub fn dispatches(&self) -> &[DispatchRecord] {
        &self.dispatches
    }

    /// Ends the compute pass and returns the recorded dispatches and barriers.
    pub fn finish(self) -> ComputePassSummary {
        ComputePassSummary {
            dispatches: self.dispatches,
            barriers: self.barriers.barriers,
        }
    }
}

// ============================================================================
// 4. RenderBundleEncoder & Immutable RenderBundle
// ============================================================================

/// Common WebGPU texture formats used in render bundle attachment descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFormat {
    Rgba8Unorm,
    Bgra8Unorm,
    Rgba16Float,
    Depth24Plus,
    Depth24PlusStencil8,
    Depth32Float,
}

/// Index buffer element format for `SetIndexBuffer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexFormat {
    Uint16,
    Uint32,
}

impl IndexFormat {
    /// Byte size / alignment of a single index element.
    pub const fn byte_size(self) -> u64 {
        match self {
            IndexFormat::Uint16 => 2,
            IndexFormat::Uint32 => 4,
        }
    }
}

/// Attachment layout descriptor shared between a [`RenderBundle`] and the
/// render pass that replays it (`GPURenderBundleEncoderDescriptor`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderBundleDescriptor {
    pub color_formats: Vec<TextureFormat>,
    pub depth_stencil_format: Option<TextureFormat>,
    pub sample_count: u32,
    pub depth_read_only: bool,
    pub stencil_read_only: bool,
}

impl RenderBundleDescriptor {
    /// Convenience constructor for a standard single-color, 1x MSAA bundle.
    pub fn single_color(
        color_format: TextureFormat,
        depth_stencil_format: Option<TextureFormat>,
    ) -> Self {
        Self {
            color_formats: alloc::vec![color_format],
            depth_stencil_format,
            sample_count: 1,
            depth_read_only: false,
            stencil_read_only: false,
        }
    }

    /// Validates descriptor invariants.
    pub fn validate(&self) -> Result<(), WebGpuError> {
        if self.sample_count != 1 && self.sample_count != 4 {
            return Err(WebGpuError::InvalidSampleCount {
                sample_count: self.sample_count,
            });
        }
        if self.color_formats.is_empty() && self.depth_stencil_format.is_none() {
            return Err(WebGpuError::EmptyAttachments);
        }
        Ok(())
    }

    /// Returns `true` if `self` is compatible with a render pass target descriptor.
    pub fn is_compatible_with(&self, target: &Self) -> bool {
        self.color_formats == target.color_formats
            && self.depth_stencil_format == target.depth_stencil_format
            && self.sample_count == target.sample_count
            && (!target.depth_read_only || self.depth_read_only)
            && (!target.stencil_read_only || self.stencil_read_only)
    }
}

/// Pre-recorded command inside an immutable [`RenderBundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderBundleCommand {
    SetPipeline {
        pipeline_id: u32,
    },
    SetBindGroup {
        group_index: u32,
        bind_group_id: u32,
        dynamic_offsets: Vec<u32>,
    },
    SetVertexBuffer {
        slot: u32,
        buffer_id: u32,
        offset: u64,
        size: Option<u64>,
    },
    SetIndexBuffer {
        buffer_id: u32,
        format: IndexFormat,
        offset: u64,
        size: Option<u64>,
    },
    Draw {
        vertex_count: u32,
        first_vertex: u32,
    },
    DrawIndexed {
        index_count: u32,
        first_index: u32,
        base_vertex: i32,
    },
    DrawInstanced {
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    },
    DrawIndexedInstanced {
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    },
}

impl RenderBundleCommand {
    /// Returns `true` if this command is a draw call.
    pub const fn is_draw(&self) -> bool {
        matches!(
            self,
            RenderBundleCommand::Draw { .. }
                | RenderBundleCommand::DrawIndexed { .. }
                | RenderBundleCommand::DrawInstanced { .. }
                | RenderBundleCommand::DrawIndexedInstanced { .. }
        )
    }
}

/// Encoder that validates and records render commands into an immutable [`RenderBundle`].
#[derive(Clone, Debug)]
pub struct RenderBundleEncoder {
    descriptor: RenderBundleDescriptor,
    commands: Vec<RenderBundleCommand>,
    pipeline_bound: Option<u32>,
    bind_groups: [Option<u32>; MAX_BIND_GROUPS],
    vertex_buffers: [Option<u32>; MAX_VERTEX_BUFFERS],
    index_buffer: Option<(u32, IndexFormat)>,
}

impl RenderBundleEncoder {
    /// Creates a new [`RenderBundleEncoder`] after validating `descriptor`.
    pub fn new(descriptor: RenderBundleDescriptor) -> Result<Self, WebGpuError> {
        descriptor.validate()?;
        Ok(Self {
            descriptor,
            commands: Vec::new(),
            pipeline_bound: None,
            bind_groups: [None; MAX_BIND_GROUPS],
            vertex_buffers: [None; MAX_VERTEX_BUFFERS],
            index_buffer: None,
        })
    }

    /// Records `SetPipeline`.
    pub fn set_pipeline(&mut self, pipeline_id: u32) -> Result<(), WebGpuError> {
        if pipeline_id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        self.pipeline_bound = Some(pipeline_id);
        self.commands
            .push(RenderBundleCommand::SetPipeline { pipeline_id });
        Ok(())
    }

    /// Records `SetBindGroup` with optional dynamic buffer offsets (256-byte aligned).
    pub fn set_bind_group(
        &mut self,
        group_index: u32,
        bind_group_id: u32,
        dynamic_offsets: &[u32],
    ) -> Result<(), WebGpuError> {
        let idx = group_index as usize;
        if idx >= MAX_BIND_GROUPS {
            return Err(WebGpuError::InvalidGroupIndex {
                group_index,
                max: MAX_BIND_GROUPS,
            });
        }
        if bind_group_id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        let align = MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT as u32;
        for &offset in dynamic_offsets {
            if offset % align != 0 {
                return Err(WebGpuError::DynamicOffsetUnaligned {
                    offset,
                    alignment: align,
                });
            }
        }
        self.bind_groups[idx] = Some(bind_group_id);
        self.commands.push(RenderBundleCommand::SetBindGroup {
            group_index,
            bind_group_id,
            dynamic_offsets: dynamic_offsets.to_vec(),
        });
        Ok(())
    }

    /// Records `SetBindGroup` while validating dynamic offset count against `bind_group`'s layout.
    pub fn set_bind_group_checked(
        &mut self,
        group_index: u32,
        bind_group: &BindGroup,
        dynamic_offsets: &[u32],
    ) -> Result<(), WebGpuError> {
        let expected = bind_group.layout().dynamic_offset_count();
        if dynamic_offsets.len() != expected {
            return Err(WebGpuError::DynamicOffsetCountMismatch {
                expected,
                actual: dynamic_offsets.len(),
            });
        }
        self.set_bind_group(group_index, bind_group.id(), dynamic_offsets)
    }

    /// Records `SetVertexBuffer` (4-byte offset alignment per WebGPU spec).
    pub fn set_vertex_buffer(
        &mut self,
        slot: u32,
        buffer_id: u32,
        offset: u64,
        size: Option<u64>,
    ) -> Result<(), WebGpuError> {
        let idx = slot as usize;
        if idx >= MAX_VERTEX_BUFFERS {
            return Err(WebGpuError::InvalidVertexSlot {
                slot,
                max: MAX_VERTEX_BUFFERS,
            });
        }
        if buffer_id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        if offset % 4 != 0 {
            return Err(WebGpuError::InvalidBufferOffset {
                offset,
                alignment: 4,
            });
        }
        self.vertex_buffers[idx] = Some(buffer_id);
        self.commands.push(RenderBundleCommand::SetVertexBuffer {
            slot,
            buffer_id,
            offset,
            size,
        });
        Ok(())
    }

    /// Records `SetIndexBuffer` (2-byte alignment for `Uint16`, 4-byte for `Uint32`).
    pub fn set_index_buffer(
        &mut self,
        buffer_id: u32,
        format: IndexFormat,
        offset: u64,
        size: Option<u64>,
    ) -> Result<(), WebGpuError> {
        if buffer_id == 0 {
            return Err(WebGpuError::InvalidObjectId);
        }
        let align = format.byte_size();
        if offset % align != 0 {
            return Err(WebGpuError::InvalidBufferOffset {
                offset,
                alignment: align,
            });
        }
        self.index_buffer = Some((buffer_id, format));
        self.commands.push(RenderBundleCommand::SetIndexBuffer {
            buffer_id,
            format,
            offset,
            size,
        });
        Ok(())
    }

    /// Records a non-indexed, single-instance `Draw` command.
    pub fn draw(&mut self, vertex_count: u32, first_vertex: u32) -> Result<(), WebGpuError> {
        if self.pipeline_bound.is_none() {
            return Err(WebGpuError::NoPipelineBound);
        }
        self.commands.push(RenderBundleCommand::Draw {
            vertex_count,
            first_vertex,
        });
        Ok(())
    }

    /// Records an indexed, single-instance `DrawIndexed` command.
    pub fn draw_indexed(
        &mut self,
        index_count: u32,
        first_index: u32,
        base_vertex: i32,
    ) -> Result<(), WebGpuError> {
        if self.pipeline_bound.is_none() {
            return Err(WebGpuError::NoPipelineBound);
        }
        if self.index_buffer.is_none() {
            return Err(WebGpuError::NoIndexBufferBound);
        }
        self.commands.push(RenderBundleCommand::DrawIndexed {
            index_count,
            first_index,
            base_vertex,
        });
        Ok(())
    }

    /// Records a non-indexed `DrawInstanced` command.
    pub fn draw_instanced(
        &mut self,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), WebGpuError> {
        if self.pipeline_bound.is_none() {
            return Err(WebGpuError::NoPipelineBound);
        }
        self.commands.push(RenderBundleCommand::DrawInstanced {
            vertex_count,
            instance_count,
            first_vertex,
            first_instance,
        });
        Ok(())
    }

    /// Records an indexed `DrawIndexedInstanced` command.
    pub fn draw_indexed_instanced(
        &mut self,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), WebGpuError> {
        if self.pipeline_bound.is_none() {
            return Err(WebGpuError::NoPipelineBound);
        }
        if self.index_buffer.is_none() {
            return Err(WebGpuError::NoIndexBufferBound);
        }
        self.commands
            .push(RenderBundleCommand::DrawIndexedInstanced {
                index_count,
                instance_count,
                first_index,
                base_vertex,
                first_instance,
            });
        Ok(())
    }

    /// Consumes the encoder and seals all recorded commands into an immutable [`RenderBundle`].
    pub fn finish(self) -> RenderBundle {
        let draw_count = self.commands.iter().filter(|c| c.is_draw()).count();
        RenderBundle {
            descriptor: self.descriptor,
            commands: self.commands.into_boxed_slice(),
            draw_count,
        }
    }
}

/// Immutable, pre-validated WebGPU `GPURenderBundle` ready for zero-validation replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderBundle {
    descriptor: RenderBundleDescriptor,
    commands: Box<[RenderBundleCommand]>,
    draw_count: usize,
}

impl RenderBundle {
    /// Returns the bundle's attachment compatibility descriptor.
    pub fn descriptor(&self) -> &RenderBundleDescriptor {
        &self.descriptor
    }

    /// Returns the immutable slice of pre-recorded commands.
    pub fn commands(&self) -> &[RenderBundleCommand] {
        &self.commands
    }

    /// Total number of recorded commands.
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// Number of draw commands in this bundle.
    pub const fn draw_count(&self) -> usize {
        self.draw_count
    }

    /// Returns `true` if no commands were recorded.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Replays this bundle into `sink` after checking attachment compatibility
    /// with `target_desc`. Returns the number of commands executed.
    pub fn replay<S: RenderBundleSink>(
        &self,
        target_desc: &RenderBundleDescriptor,
        sink: &mut S,
    ) -> Result<usize, WebGpuError> {
        if !self.descriptor.is_compatible_with(target_desc) {
            return Err(WebGpuError::BundleDescriptorMismatch);
        }
        sink.begin_bundle();
        for cmd in self.commands.iter() {
            sink.execute(cmd);
        }
        sink.end_bundle();
        Ok(self.commands.len())
    }
}

/// Target sink receiving replayed commands from one or more [`RenderBundle`]s.
pub trait RenderBundleSink {
    /// Called before replaying a bundle (implementations should reset bundle-local state).
    fn begin_bundle(&mut self) {}
    /// Executes a single pre-validated command.
    fn execute(&mut self, command: &RenderBundleCommand);
    /// Called after replaying a bundle (bundle state does not leak to subsequent bundles).
    fn end_bundle(&mut self) {}
}

/// Replays a slice of [`RenderBundle`]s sequentially into `sink` (mirrors
/// `GPURenderPassEncoder.executeBundles`), returning total commands executed.
pub fn execute_render_bundles<S: RenderBundleSink>(
    target_desc: &RenderBundleDescriptor,
    bundles: &[&RenderBundle],
    sink: &mut S,
) -> Result<usize, WebGpuError> {
    // Validate all bundles upfront so a mismatch never partially executes.
    for bundle in bundles {
        if !bundle.descriptor().is_compatible_with(target_desc) {
            return Err(WebGpuError::BundleDescriptorMismatch);
        }
    }
    let mut total = 0usize;
    for bundle in bundles {
        total += bundle.replay(target_desc, sink)?;
    }
    Ok(total)
}

// ============================================================================
// 5. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_compute_layout(id: u32) -> BindGroupLayout {
        BindGroupLayout::new(
            id,
            vec![
                BindGroupLayoutEntry::new(0, ShaderStage::Compute, BindingType::UniformBuffer)
                    .with_min_binding_size(16),
                BindGroupLayoutEntry::new(
                    1,
                    ShaderStage::Compute,
                    BindingType::StorageBuffer { read_only: true },
                ),
                BindGroupLayoutEntry::new(
                    2,
                    ShaderStage::Compute,
                    BindingType::StorageBuffer { read_only: false },
                ),
            ],
        )
        .expect("valid compute layout")
    }

    #[test]
    fn bind_group_layout_validates_visibility_and_duplicates() {
        // Duplicate binding rejected
        let dup = BindGroupLayout::new(
            1,
            vec![
                BindGroupLayoutEntry::new(0, ShaderStage::Vertex, BindingType::UniformBuffer),
                BindGroupLayoutEntry::new(0, ShaderStage::Fragment, BindingType::Sampler),
            ],
        );
        assert_eq!(dup, Err(WebGpuError::DuplicateBinding { binding: 0 }));

        // Empty visibility rejected
        let empty = BindGroupLayout::new(
            1,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStageFlags::EMPTY,
                BindingType::UniformBuffer,
            )],
        );
        assert_eq!(empty, Err(WebGpuError::EmptyVisibility { binding: 0 }));

        // Writable storage buffer in Vertex stage rejected (WebGPU spec §6.2.1)
        let vertex_rw = BindGroupLayout::new(
            1,
            vec![BindGroupLayoutEntry::new(
                3,
                ShaderStage::Vertex | ShaderStage::Fragment,
                BindingType::StorageBuffer { read_only: false },
            )],
        );
        assert_eq!(
            vertex_rw,
            Err(WebGpuError::WritableStorageInVertexStage { binding: 3 })
        );

        // Read-only storage buffer in Vertex stage is allowed
        let vertex_ro = BindGroupLayout::new(
            2,
            vec![BindGroupLayoutEntry::new(
                3,
                ShaderStage::Vertex | ShaderStage::Fragment,
                BindingType::StorageBuffer { read_only: true },
            )],
        )
        .expect("read-only storage in vertex is valid");
        assert!(vertex_ro.is_visible_to(3, ShaderStage::Vertex));
        assert!(vertex_ro.is_visible_to(3, ShaderStage::Fragment));
        assert!(!vertex_ro.is_visible_to(3, ShaderStage::Compute));
    }

    #[test]
    fn bind_group_strict_resource_and_alignment_validation() {
        let layout = BindGroupLayout::new(
            10,
            vec![
                BindGroupLayoutEntry::new(
                    0,
                    ShaderStage::Vertex | ShaderStage::Fragment,
                    BindingType::UniformBuffer,
                )
                .with_min_binding_size(64),
                BindGroupLayoutEntry::new(
                    1,
                    ShaderStage::Fragment,
                    BindingType::StorageBuffer { read_only: true },
                ),
                BindGroupLayoutEntry::new(2, ShaderStage::Fragment, BindingType::Texture2D),
                BindGroupLayoutEntry::new(3, ShaderStage::Fragment, BindingType::Sampler),
            ],
        )
        .unwrap();

        // Valid bind group (entries passed out of order to test sorting)
        let bg = BindGroup::new(
            100,
            layout.clone(),
            vec![
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler { sampler_id: 7 },
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Texture2D { texture_id: 5 },
                },
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 1,
                        offset: 256,
                        size: 64,
                        usage: BufferUsage::UNIFORM | BufferUsage::COPY_DST,
                    },
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer {
                        buffer_id: 2,
                        offset: 512,
                        size: 128,
                        usage: BufferUsage::STORAGE,
                    },
                },
            ],
        )
        .expect("valid bind group");

        assert!(bg
            .validate_stage_access(0, 0, ShaderStage::Vertex)
            .is_ok());
        assert_eq!(
            bg.validate_stage_access(0, 2, ShaderStage::Vertex),
            Err(WebGpuError::BindingNotVisibleToStage {
                group_index: 0,
                binding: 2,
                stage: ShaderStage::Vertex,
            })
        );
        assert!(bg
            .validate_stage_access(0, 2, ShaderStage::Fragment)
            .is_ok());

        // Missing binding rejected
        let missing = BindGroup::new(
            101,
            layout.clone(),
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 1,
                    offset: 0,
                    size: 64,
                    usage: BufferUsage::UNIFORM,
                },
            }],
        );
        assert_eq!(missing, Err(WebGpuError::MissingBinding { binding: 1 }));

        // Wrong buffer usage rejected
        let wrong_usage = BindGroup::new(
            102,
            layout.clone(),
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 1,
                        offset: 0,
                        size: 64,
                        usage: BufferUsage::STORAGE, // needs UNIFORM
                    },
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer {
                        buffer_id: 2,
                        offset: 0,
                        size: 64,
                        usage: BufferUsage::STORAGE,
                    },
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Texture2D { texture_id: 5 },
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler { sampler_id: 7 },
                },
            ],
        );
        assert_eq!(
            wrong_usage,
            Err(WebGpuError::InvalidBufferUsage {
                binding: 0,
                buffer_id: 1,
            })
        );

        // Unaligned buffer offset rejected
        let unaligned = BindGroup::new(
            103,
            layout.clone(),
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 1,
                        offset: 128, // must be multiple of 256
                        size: 64,
                        usage: BufferUsage::UNIFORM,
                    },
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer {
                        buffer_id: 2,
                        offset: 0,
                        size: 64,
                        usage: BufferUsage::STORAGE,
                    },
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Texture2D { texture_id: 5 },
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler { sampler_id: 7 },
                },
            ],
        );
        assert_eq!(
            unaligned,
            Err(WebGpuError::BufferOffsetUnaligned {
                binding: 0,
                offset: 128,
                alignment: 256,
            })
        );

        // Resource type mismatch rejected
        let mismatch = BindGroup::new(
            104,
            layout,
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 1,
                        offset: 0,
                        size: 64,
                        usage: BufferUsage::UNIFORM,
                    },
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer {
                        buffer_id: 2,
                        offset: 0,
                        size: 64,
                        usage: BufferUsage::STORAGE,
                    },
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler { sampler_id: 5 }, // expected Texture2D
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler { sampler_id: 7 },
                },
            ],
        );
        assert_eq!(
            mismatch,
            Err(WebGpuError::ResourceTypeMismatch {
                binding: 2,
                expected: BindingType::Texture2D,
            })
        );
    }

    #[test]
    fn compute_pass_workgroup_bounds_and_noop_zero_dispatch() {
        let layout = sample_compute_layout(1);
        let pipeline = ComputePipeline::new(10, [64, 1, 1], vec![layout.clone()]).unwrap();
        let bg = BindGroup::new(
            20,
            layout,
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 1,
                        offset: 0,
                        size: 16,
                        usage: BufferUsage::UNIFORM,
                    },
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer {
                        buffer_id: 2,
                        offset: 0,
                        size: 1024,
                        usage: BufferUsage::STORAGE,
                    },
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer {
                        buffer_id: 3,
                        offset: 0,
                        size: 1024,
                        usage: BufferUsage::STORAGE,
                    },
                },
            ],
        )
        .unwrap();

        let mut pass = ComputePass::new();
        assert_eq!(
            pass.dispatch_workgroups(1, 1, 1),
            Err(WebGpuError::NoPipelineBound)
        );

        pass.set_pipeline(pipeline);
        assert_eq!(
            pass.dispatch_workgroups(1, 1, 1),
            Err(WebGpuError::MissingBindGroup { group_index: 0 })
        );

        pass.set_bind_group(0, bg).unwrap();

        // Bounds check: > 65535 rejected on X, Y, Z
        assert_eq!(
            pass.dispatch_workgroups(65_536, 1, 1),
            Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::X,
                count: 65_536,
                max: 65_535,
            })
        );
        assert_eq!(
            pass.dispatch_workgroups(1, 65_536, 1),
            Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::Y,
                count: 65_536,
                max: 65_535,
            })
        );
        assert_eq!(
            pass.dispatch_workgroups(1, 1, 65_536),
            Err(WebGpuError::WorkgroupCountExceeded {
                axis: WorkgroupAxis::Z,
                count: 65_536,
                max: 65_535,
            })
        );

        // Zero-dimension dispatch is valid no-op (no barriers recorded)
        let noop = pass.dispatch_workgroups(0, 10, 1).unwrap();
        assert_eq!(noop.total_workgroups, 0);
        assert!(noop.barriers_emitted.is_empty());
        assert_eq!(pass.barrier_tracker().last_access(3), None);

        // Max boundary 65535 is allowed
        let max_ok = pass.dispatch_workgroups(65_535, 1, 1).unwrap();
        assert_eq!(max_ok.total_workgroups, 65_535);
        assert_eq!(
            pass.barrier_tracker().last_access(3),
            Some(BufferAccess::Write)
        );
    }

    #[test]
    fn compute_pass_barrier_tracker_detects_raw_war_waw_and_aliasing() {
        let layout = sample_compute_layout(1);
        let pipeline = ComputePipeline::new(10, [32, 1, 1], vec![layout.clone()]).unwrap();

        let make_bg = |id: u32, uniform_buf: u32, ro_buf: u32, rw_buf: u32| {
            BindGroup::new(
                id,
                layout.clone(),
                vec![
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer {
                            buffer_id: uniform_buf,
                            offset: 0,
                            size: 16,
                            usage: BufferUsage::UNIFORM,
                        },
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Buffer {
                            buffer_id: ro_buf,
                            offset: 0,
                            size: 256,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Buffer {
                            buffer_id: rw_buf,
                            offset: 0,
                            size: 256,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                ],
            )
            .unwrap()
        };

        let mut pass = ComputePass::new();
        pass.set_pipeline(pipeline);

        // Dispatch 0: read buf 1 (uniform), read buf 2 (ro), write buf 3 (rw) -> no barriers
        pass.set_bind_group(0, make_bg(100, 1, 2, 3)).unwrap();
        let d0 = pass.dispatch_workgroups(4, 1, 1).unwrap();
        assert!(d0.barriers_emitted.is_empty());

        // Intra-dispatch aliasing hazard: buf 3 bound both ro and rw in same dispatch -> error!
        pass.set_bind_group(0, make_bg(101, 1, 3, 3)).unwrap();
        assert_eq!(
            pass.dispatch_workgroups(4, 1, 1),
            Err(WebGpuError::StorageBufferAliasingHazard { buffer_id: 3 })
        );

        // Dispatch 1 (ping-pong): read buf 1 (RAR: no barrier), read buf 3 (RAW!), write buf 2 (WAR!)
        pass.set_bind_group(0, make_bg(102, 1, 3, 2)).unwrap();
        let d1 = pass.dispatch_workgroups(4, 1, 1).unwrap();
        assert_eq!(
            d1.barriers_emitted,
            vec![
                MemoryBarrier {
                    dispatch_index: 1,
                    buffer_id: 2,
                    kind: HazardKind::WriteAfterRead,
                },
                MemoryBarrier {
                    dispatch_index: 1,
                    buffer_id: 3,
                    kind: HazardKind::ReadAfterWrite,
                },
            ]
        );

        // Dispatch 2: write buf 2 again (WAW!), read buf 3 again (RAR: no barrier)
        let d2 = pass.dispatch_workgroups(4, 1, 1).unwrap();
        assert_eq!(
            d2.barriers_emitted,
            vec![MemoryBarrier {
                dispatch_index: 2,
                buffer_id: 2,
                kind: HazardKind::WriteAfterWrite,
            }]
        );

        let summary = pass.finish();
        assert_eq!(summary.dispatches.len(), 3);
        assert_eq!(summary.barriers.len(), 3);
    }

    #[test]
    fn render_bundle_encoder_validation_and_immutable_replay() {
        let desc = RenderBundleDescriptor::single_color(
            TextureFormat::Bgra8Unorm,
            Some(TextureFormat::Depth24Plus),
        );
        let mut enc = RenderBundleEncoder::new(desc.clone()).unwrap();

        // Drawing without pipeline fails
        assert_eq!(enc.draw(3, 0), Err(WebGpuError::NoPipelineBound));

        // Unaligned vertex/index/dynamic offsets fail
        assert_eq!(
            enc.set_vertex_buffer(0, 10, 2, None),
            Err(WebGpuError::InvalidBufferOffset {
                offset: 2,
                alignment: 4,
            })
        );
        assert_eq!(
            enc.set_index_buffer(11, IndexFormat::Uint32, 2, None),
            Err(WebGpuError::InvalidBufferOffset {
                offset: 2,
                alignment: 4,
            })
        );
        assert_eq!(
            enc.set_bind_group(0, 5, &[128]),
            Err(WebGpuError::DynamicOffsetUnaligned {
                offset: 128,
                alignment: 256,
            })
        );

        // Record full Three.js-style draw sequence
        enc.set_pipeline(1).unwrap();
        // Indexed draw without index buffer fails
        assert_eq!(enc.draw_indexed(6, 0, 0), Err(WebGpuError::NoIndexBufferBound));

        enc.set_bind_group(0, 50, &[0, 256]).unwrap();
        enc.set_vertex_buffer(0, 10, 0, Some(1024)).unwrap();
        enc.set_index_buffer(11, IndexFormat::Uint16, 2, Some(256))
            .unwrap();
        enc.draw(3, 0).unwrap();
        enc.draw_indexed(6, 0, 0).unwrap();
        enc.draw_instanced(36, 128, 0, 0).unwrap();
        enc.draw_indexed_instanced(36, 64, 0, 0, 0).unwrap();

        let bundle: RenderBundle = enc.finish();
        assert_eq!(bundle.command_count(), 8);
        assert_eq!(bundle.draw_count(), 4);
        assert!(!bundle.is_empty());

        #[derive(Default)]
        struct RecordingSink {
            bundles_begun: usize,
            bundles_ended: usize,
            replayed: Vec<RenderBundleCommand>,
        }
        impl RenderBundleSink for RecordingSink {
            fn begin_bundle(&mut self) {
                self.bundles_begun += 1;
            }
            fn execute(&mut self, command: &RenderBundleCommand) {
                self.replayed.push(command.clone());
            }
            fn end_bundle(&mut self) {
                self.bundles_ended += 1;
            }
        }

        // Incompatible target descriptor rejected without executing any commands
        let wrong_desc = RenderBundleDescriptor::single_color(TextureFormat::Rgba8Unorm, None);
        let mut sink = RecordingSink::default();
        assert_eq!(
            execute_render_bundles(&wrong_desc, &[&bundle], &mut sink),
            Err(WebGpuError::BundleDescriptorMismatch)
        );
        assert!(sink.replayed.is_empty());

        // Replay the same immutable bundle twice (e.g., two frames or two passes)
        let executed = execute_render_bundles(&desc, &[&bundle, &bundle], &mut sink).unwrap();
        assert_eq!(executed, 16);
        assert_eq!(sink.bundles_begun, 2);
        assert_eq!(sink.bundles_ended, 2);
        assert_eq!(sink.replayed.len(), 16);
        assert_eq!(&sink.replayed[..8], bundle.commands());
        assert_eq!(&sink.replayed[8..], bundle.commands());
    }

    #[test]
    fn render_bundle_checked_dynamic_offsets_and_descriptor_validation() {
        // Invalid sample count
        let bad_msaa = RenderBundleDescriptor {
            color_formats: vec![TextureFormat::Rgba8Unorm],
            depth_stencil_format: None,
            sample_count: 2,
            depth_read_only: false,
            stencil_read_only: false,
        };
        assert_eq!(
            RenderBundleEncoder::new(bad_msaa).unwrap_err(),
            WebGpuError::InvalidSampleCount { sample_count: 2 }
        );

        // Empty attachments
        let empty = RenderBundleDescriptor {
            color_formats: Vec::new(),
            depth_stencil_format: None,
            sample_count: 1,
            depth_read_only: false,
            stencil_read_only: false,
        };
        assert_eq!(
            RenderBundleEncoder::new(empty).unwrap_err(),
            WebGpuError::EmptyAttachments
        );

        // Dynamic offset count validation
        let layout = BindGroupLayout::new(
            1,
            vec![
                BindGroupLayoutEntry::new(0, ShaderStage::Vertex, BindingType::UniformBuffer)
                    .with_dynamic_offset(true),
            ],
        )
        .unwrap();
        let bg = BindGroup::new(
            2,
            layout,
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 9,
                    offset: 0,
                    size: 256,
                    usage: BufferUsage::UNIFORM,
                },
            }],
        )
        .unwrap();

        let desc = RenderBundleDescriptor::single_color(TextureFormat::Rgba8Unorm, None);
        let mut enc = RenderBundleEncoder::new(desc).unwrap();
        assert_eq!(
            enc.set_bind_group_checked(0, &bg, &[]),
            Err(WebGpuError::DynamicOffsetCountMismatch {
                expected: 1,
                actual: 0,
            })
        );
        enc.set_bind_group_checked(0, &bg, &[512]).unwrap();
        let bundle = enc.finish();
        assert_eq!(bundle.command_count(), 1);
    }

    #[test]
    fn compute_pipeline_rejects_invalid_workgroup_sizes() {
        assert_eq!(
            ComputePipeline::new(1, [0, 1, 1], Vec::new()),
            Err(WebGpuError::InvalidWorkgroupSize {
                workgroup_size: [0, 1, 1]
            })
        );
        assert_eq!(
            ComputePipeline::new(1, [16, 16, 2], Vec::new()),
            Err(WebGpuError::InvalidWorkgroupSize {
                workgroup_size: [16, 16, 2]
            })
        );
        assert!(ComputePipeline::new(1, [16, 16, 1], Vec::new()).is_ok());
    }

    #[test]
    fn bind_group_buffer_size_bounds_and_unexpected_binding() {
        let layout = BindGroupLayout::new(
            30,
            vec![
                BindGroupLayoutEntry::new(0, ShaderStage::Compute, BindingType::UniformBuffer)
                    .with_min_binding_size(32),
                BindGroupLayoutEntry::new(
                    1,
                    ShaderStage::Compute,
                    BindingType::StorageBuffer { read_only: false },
                ),
            ],
        )
        .unwrap();

        // Uniform size smaller than min_binding_size
        assert_eq!(
            BindGroup::new(
                1,
                layout.clone(),
                vec![
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer {
                            buffer_id: 1,
                            offset: 0,
                            size: 16,
                            usage: BufferUsage::UNIFORM,
                        },
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Buffer {
                            buffer_id: 2,
                            offset: 0,
                            size: 16,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                ],
            ),
            Err(WebGpuError::BufferSizeTooSmall {
                binding: 0,
                size: 16,
                min_size: 32,
            })
        );

        // Uniform size > MAX_UNIFORM_BUFFER_BINDING_SIZE
        assert_eq!(
            BindGroup::new(
                2,
                layout.clone(),
                vec![
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer {
                            buffer_id: 1,
                            offset: 0,
                            size: MAX_UNIFORM_BUFFER_BINDING_SIZE + 16,
                            usage: BufferUsage::UNIFORM,
                        },
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Buffer {
                            buffer_id: 2,
                            offset: 0,
                            size: 16,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                ],
            ),
            Err(WebGpuError::BufferSizeTooLarge {
                binding: 0,
                size: MAX_UNIFORM_BUFFER_BINDING_SIZE + 16,
                max_size: MAX_UNIFORM_BUFFER_BINDING_SIZE,
            })
        );

        // Storage size not a multiple of 4 bytes
        assert_eq!(
            BindGroup::new(
                3,
                layout.clone(),
                vec![
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer {
                            buffer_id: 1,
                            offset: 0,
                            size: 32,
                            usage: BufferUsage::UNIFORM,
                        },
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Buffer {
                            buffer_id: 2,
                            offset: 0,
                            size: 10,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                ],
            ),
            Err(WebGpuError::BufferSizeUnaligned {
                binding: 1,
                size: 10,
                alignment: 4,
            })
        );

        // Unexpected extra binding rejected
        assert_eq!(
            BindGroup::new(
                4,
                layout,
                vec![
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer {
                            buffer_id: 1,
                            offset: 0,
                            size: 32,
                            usage: BufferUsage::UNIFORM,
                        },
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Buffer {
                            buffer_id: 2,
                            offset: 0,
                            size: 16,
                            usage: BufferUsage::STORAGE,
                        },
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: BindingResource::Sampler { sampler_id: 1 },
                    },
                ],
            ),
            Err(WebGpuError::UnexpectedBinding { binding: 9 })
        );
    }

    #[test]
    fn compute_pass_cross_group_aliasing_and_layout_mismatch() {
        let g0_layout = BindGroupLayout::new(
            1,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: false },
            )],
        )
        .unwrap();
        let g1_layout = BindGroupLayout::new(
            2,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: true },
            )],
        )
        .unwrap();

        let pipeline =
            ComputePipeline::new(5, [8, 8, 1], vec![g0_layout.clone(), g1_layout.clone()]).unwrap();

        let bg0 = BindGroup::new(
            10,
            g0_layout.clone(),
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 42,
                    offset: 0,
                    size: 64,
                    usage: BufferUsage::STORAGE,
                },
            }],
        )
        .unwrap();

        // Bind group with wrong layout at group 1
        let mut pass = ComputePass::new();
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bg0.clone()).unwrap();
        pass.set_bind_group(1, bg0).unwrap();
        assert_eq!(
            pass.dispatch_workgroups(1, 1, 1),
            Err(WebGpuError::BindGroupLayoutMismatch {
                group_index: 1,
                expected_layout: 2,
                actual_layout: 1,
            })
        );

        // Cross-group aliasing: buffer 42 written in group 0 and read in group 1
        let bg1_aliased = BindGroup::new(
            11,
            g1_layout,
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 42,
                    offset: 0,
                    size: 64,
                    usage: BufferUsage::STORAGE,
                },
            }],
        )
        .unwrap();
        pass.set_bind_group(1, bg1_aliased).unwrap();
        assert_eq!(
            pass.dispatch_workgroups(1, 1, 1),
            Err(WebGpuError::StorageBufferAliasingHazard { buffer_id: 42 })
        );
    }

    #[test]
    fn render_bundle_depth_read_only_compatibility_and_slot_bounds() {
        let rw_desc = RenderBundleDescriptor::single_color(
            TextureFormat::Bgra8Unorm,
            Some(TextureFormat::Depth32Float),
        );
        let mut ro_desc = rw_desc.clone();
        ro_desc.depth_read_only = true;

        // Read-only bundle can replay into both read-only and read-write passes.
        assert!(ro_desc.is_compatible_with(&ro_desc));
        assert!(ro_desc.is_compatible_with(&rw_desc));
        // Read-write bundle cannot replay into a read-only depth pass.
        assert!(!rw_desc.is_compatible_with(&ro_desc));

        let mut enc = RenderBundleEncoder::new(rw_desc).unwrap();
        assert_eq!(
            enc.set_bind_group(MAX_BIND_GROUPS as u32, 1, &[]),
            Err(WebGpuError::InvalidGroupIndex {
                group_index: MAX_BIND_GROUPS as u32,
                max: MAX_BIND_GROUPS,
            })
        );
        assert_eq!(
            enc.set_vertex_buffer(MAX_VERTEX_BUFFERS as u32, 1, 0, None),
            Err(WebGpuError::InvalidVertexSlot {
                slot: MAX_VERTEX_BUFFERS as u32,
                max: MAX_VERTEX_BUFFERS,
            })
        );
    }
}
