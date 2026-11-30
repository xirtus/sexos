// SPDX-License-Identifier: GPL-3.0-only
//! Types more than one Shell area uses.
use crate::*;

/// Kind of Linen object. Maps to H1 §2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LinenObjectKind {
    Project = 0,
    Document = 1,
    CodeFile = 2,
    MediaAsset = 3,
    BuildArtifact = 4,
    Folder = 5,
    Reference = 6,
    ImportPlaceholder = 7,
    BellEventReference = 8,
    QuilWorkspaceReference = 9,
    MeshDiagnosticReference = 10,
}

/// Lifecycle state of a Linen object. Maps to H1 §3 lifecycle_state field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LinenObjectState {
    Allocated = 0,
    Loaded = 1,
    Modified = 2,
    Saved = 3,
    Archived = 4,
}

/// Fixed-size Linen object record. All fields are scalar or fixed-cap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LinenObject {
    pub(crate) object_id: u64,
    pub(crate) kind: LinenObjectKind,
    pub(crate) state: LinenObjectState,
    pub(crate) parent_id: u64,
    pub(crate) project_id: u64,
    pub(crate) grant_ref: u64,
    pub(crate) linked_surface_id: u64,
    pub(crate) flags: u32,
    pub(crate) display_name: &'static str,
    /// Raw name bytes fetched from Linen PD (remote objects only).
    /// name_len == 0 means use display_name. Sanitized to printable ASCII.
    pub(crate) name: [u8; 24],
    pub(crate) name_len: u8,
    /// LINEN_LIVE_V1: DiskFS V3 path_id + 1 (0 = not disk-backed).
    pub(crate) disk_path: u8,
}
#[derive(Clone,Copy)]pub(crate) struct LauncherFocus {
    pub(crate) target:u32,pub(crate) task:u32,pub(crate) frame:u64,pub(crate) action:launcher::LiveAction,pub(crate) from:u8,pub(crate) to:u8,
    pub(crate) expected_focus:u64,pub(crate) requested:bool,pub(crate) turns:u32,pub(crate) start:u64,pub(crate) last:u64,
}

/// Kind of Quil buffer. Maps to H2 §2 workstation object types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum QuilBufferKind {
    Text = 0,
    Code = 1,
    DesignNote = 2,
    ReviewNote = 3,
    Diagnostic = 4,
    BuildOutput = 5,
    AgentTask = 6,
    LinenObjectView = 7,
}

/// Lifecycle state of a Quil buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum QuilBufferState {
    Allocated = 0,
    Open = 1,
    Dirty = 2,
    ReadOnly = 3,
    Closed = 4,
    Missing = 5,
}

/// Fixed-size Quil buffer record. All fields are scalar or fixed-cap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QuilBuffer {
    pub(crate) buffer_id: u64,
    pub(crate) kind: QuilBufferKind,
    pub(crate) state: QuilBufferState,
    pub(crate) linen_object_ref: u64,
    pub(crate) project_id: u64,
    pub(crate) grant_ref: u64,
    pub(crate) linked_surface_id: u64,
    pub(crate) flags: u32,
    pub(crate) display_name: &'static str,
}

// ── C2: Collar-Gated Operation Policy ─────────────────────────────────────────
// V2 policy table replaces J5 AllowStub with grant table lookup for
// LinkObjectToBuffer. No real Collar PD, no ABI changes, no persistence.
// See docs/handoff/C2_COLLAR_POLICY_TABLE_V2.md

/// Operation kinds that may require Collar authority.
/// V3: includes system capability operations for the review model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarOperation {
    OpenObject = 0,
    RenameObject = 1,
    ArchiveObject = 2,
    SaveBuffer = 3,
    BuildTarget = 4,
    RunTarget = 5,
    LinkObjectToBuffer = 6,
    /// System capability: may access Bell notification service.
    AccessBell = 7,
    /// System capability: may access SexFiles VFS storage.
    AccessSexFiles = 8,
    /// Raw framebuffer/display-policy authority — always denied.
    AccessDisplay = 9,
    /// Shell policy ownership — always denied.
    AccessShellPolicy = 10,
}

/// Decision from the Collar operation gate.
/// V2: Allow/Deny replaces AllowStub for wired operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarDecision {
    /// V2: Operation permitted — grant table match found.
    Allow = 0,
    /// V2: Operation denied — no matching active grant.
    Deny = 1,
    /// Referenced Linen object not found.
    DenyMissingObject = 2,
    /// Referenced Quil buffer not found.
    DenyMissingBuffer = 3,
    /// Operation would require a real Collar grant (future).
    NeedsGrantLater = 4,
    /// Operation blocked by STOP FIRST policy.
    BlockedStopFirst = 5,
}

// ── C2: Collar Grant Table + Audit Ring ───────────────────────────────────────
// Shell-local V2 policy table. Replaces AllowStub for LinkObjectToBuffer.
// No real Collar PD, no ABI changes, no persistence.
// See docs/handoff/C2_COLLAR_POLICY_TABLE_V2.md

/// State of a Collar grant record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarGrantState {
    Active = 0,
    Revoked = 1,
    Expired = 2,
    Tombstoned = 3,
}

/// A single Collar grant record. Fixed-size, no heap, no strings.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct CollarGrant {
    pub(crate) grant_id: u64,
    pub(crate) subject_id: u64,
    pub(crate) object_id: u64,
    pub(crate) operation_mask: u64,
    pub(crate) generation: u64,
    pub(crate) state: CollarGrantState,
}

// ── A3: Lifecycle State Model ─────────────────────────────────────────────────
// Additive metadata only. No behavior change.
// See docs/handoff/A2_COMPOSITOR_LIFECYCLE_FSM_SPEC_V1.md

/// Canonical lifecycle states for a shell-managed surface.
/// Focus is NOT a lifecycle state — tracked separately via FocusRef.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LifecycleState {
    /// SurfaceId reserved but no frame mapped. No display state.
    Allocated = 0,
    /// Surface attached to a Frame. Has geometry but may not be visible.
    Mapped = 1,
    /// Surface in active scene, frame not minimized, z-order includes it.
    Visible = 2,
    /// Surface's frame is in a non-active scene. No input routing.
    Hidden = 3,
    /// Frame collapsed. Surface hidden. No pointer focus.
    Minimized = 4,
    /// Close requested — irreversible. Must transition to Tombstoned.
    Closing = 5,
    /// Surface dead but record exists. Cannot receive focus.
    Tombstoned = 6,
    /// Terminal. SurfaceId eligible for reuse only with generation safety.
    Destroyed = 7,
}

/// Per-surface lifecycle metadata.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SurfaceLifecycle {
    pub(crate) state: LifecycleState,
    pub(crate) generation: u64,
}

/// A6: Reason for a tombstone event recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TombstoneReason {
    /// Normal frame-light close button.
    CloseRequested = 0,
    /// Focus cleared because surface is dead or lifecycle-invalid.
    FocusCleared = 1,
    /// Drag cancelled because surface is dead.
    DragCancelled = 2,
    /// Keyboard-triggered DestroyFocused action.
    DestroyCommand = 3,
    /// Final Tombstoned -> Destroyed transition (future, not yet wired).
    FinalDestroy = 4,
}

/// A6: Tombstone event — records a surface death transition with context.
/// Stored in a fixed-size ring buffer for observability and proof.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TombstoneEvent {
    /// The surface whose lifecycle changed.
    pub(crate) surface_id: u64,
    /// Lifecycle generation at time of recording.
    pub(crate) generation: u64,
    /// LifecycleState before the transition.
    pub(crate) old_state: LifecycleState,
    /// LifecycleState after the transition (or same for focus/drag clears).
    pub(crate) new_state: LifecycleState,
    /// Why this event was recorded.
    pub(crate) reason: TombstoneReason,
    /// Frame the surface belongs to (0 if unknown/no frame).
    pub(crate) frame_id: u32,
    /// Tab index within the frame (0 if unknown/single-tab).
    pub(crate) tab_index: u8,
}

/// In-memory appearance settings state. No persistence in V1.
/// Initialized to BottleGlass defaults at compile time.
#[derive(Clone, Copy)]
pub(crate) struct SceneAppearanceState {
    /// Active preset index (0..PRESET_COUNT-1).
    pub(crate) preset_idx: u8,
    /// 0 = use preset colors; nonzero = substitute nonzero custom_colors over preset.
    pub(crate) use_custom_colors: u8,
    /// Chrome layout flags (all bits reserved in V1; top bar via 0xFD, not here).
    pub(crate) chrome_flags: u8,
    /// Accessibility flags (bit 0 = high_contrast, bit 1 = colorblind_safe,
    /// bit 2 = stronger_focus_ring, bit 3 = larger_targets).
    pub(crate) accessibility_flags: u8,
    /// Custom color overrides (same layout as TokenPreset).
    /// Only slots with nonzero value override the preset when use_custom_colors != 0.
    pub(crate) custom_colors: [u32; 8],
}

// ── Policy Model ──────────────────────────────────────────────────────────
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceAction {
    MoveLeft, MoveRight, MoveUp, MoveDown,
    FocusToggle,
    Focus100, Focus101, Focus102, Focus103, Focus200,
    DestroyFocused,
    RecreateFocused,
    RestoreMinimized,
    ToggleTopBar,
    ToggleLinen,       // F8 — open/focus/toggle Linen surface
    ToggleQuil,        // F9 — open/focus/toggle Quil surface
    ToggleMesh,        // F12 — open/focus/toggle Mesh placeholder
    ToggleCollar,      // Insert — open/focus/toggle Collar placeholder
    ToggleBell,        // PageDown — open/focus/toggle Bell placeholder
    ToggleSpindle,     // Scroll Lock — open/focus/toggle Spindle terminal
    ToggleAtlas,       // F10 — toggle Atlas overview mode
    ToggleCommandPalette, // backtick — toggle command palette
    ToggleSceneSettingsPanel,
    CycleRenderTokenPreset,
    CycleCustomTint,
    ResetAll,
    SnapLeft, SnapRight, Maximize, Center,
    SnapHome, SnapEnd,
    ShrinkWidth, GrowWidth, ShrinkHeight, GrowHeight,
    LegacyFocusToggle,
    // K4: Cycle Linen object selection forward (J) / backward (K).
    SelectNextLinenObject,
    SelectPrevLinenObject,
    // J4: Open selected Linen object into a Quil buffer.
    OpenObjectInQuil,
    // D3: Accessibility keyboard actions using semantic node tree.
    AccessFocusNext,
    AccessFocusPrev,
    AccessActivate,
    // D3B: Complete shell-owned accessibility keyboard actions.
    AccessClose,         // close focused frame (F11)
    AccessZoomToggle,    // toggle zoom on focused frame (Esc)
    AccessSceneNext,     // switch to next scene (deferred binding)
    AccessScenePrev,     // switch to previous scene (deferred binding)
}

/// Shell view mode: determines whether the shell is in Desktop or Atlas overview mode.
/// Derived from ATLAS_MODE_ENABLED. Desktop is the default boot state.
/// Phase A state model proof: provides explicit state discriminant for gate verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellViewMode {
    Desktop,
    Atlas,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelKind {
    Launcher,
    Status,
    Clock,
    Bell,
    Settings,
}

/// Typed result of a hit-test. Distinguishes app surfaces from chrome elements
/// and background for future Frame Chrome input routing.
/// V1: Surface and None are produced. SilkBar is returned by handle_silkbar_click
/// separately. FrameChrome is produced from rim/tab-strip geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitTarget {
    /// No surface or chrome element at this position.
    None,
    /// A clickable app/desktop surface. The u64 is the surface_id.
    Surface(u64),
    /// Future: frame chrome (tab strip, resize handle, close button, neon rim).
    FrameChrome { frame_id: u32, kind: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Left, Right, Top, Bottom,
    TopLeft, TopRight, BottomLeft, BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InteractionState {
    Idle,
    ClickPending,
    Dragging { surface_id: u64, current_x: i32, current_y: i32 },
    PanelActive { panel: PanelKind },
    Resizing {
        surface_id: u64,
        edge: ResizeEdge,
        start_x: i32,
        start_y: i32,
        start_w: u32,
        start_h: u32,
        pending_dx: i32,
        pending_dy: i32,
    },
    TabDragging {
        frame_id: u32,
        start_tab: u8,
        start_x: i32,
        start_y: i32,
        current_tab: u8,
    },
}

pub(crate) struct WindowState {
    pub(crate) desc: WindowDescriptor,
}

/// A tab wraps an existing surface_id with shell-level metadata.
/// The surface remains the app/display object; the tab is shell policy only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ShellTab {
    pub(crate) surface_id: u64,
    /// Reserved for future tab title string handle or content ID.
    pub(crate) title_id: u64,
    /// Reserved for future flags (pinned, muted, loading, etc.).
    pub(crate) flags: u32,
}

/// A frame is a tiled container that owns one or more tabs.
/// The active tab determines which surface is visible/interactable.
/// Frame chrome (neon rim, tab strip) is rendered by sexdisplay based on
/// policy-driven descriptors emitted by silk-shell. This phase defines
/// the model only — no renderer changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ShellFrame {
    pub(crate) frame_id: u32,
    /// Index into tabs[] for the currently active tab.
    pub(crate) active_tab: u8,
    /// Number of valid entries in tabs[] (must be >= 1 for a valid frame).
    pub(crate) tab_count: u8,
    /// Fixed-size tab array. Unused entries are None.
    pub(crate) tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize],
    /// The workspace/scene this frame belongs to.
    pub(crate) scene_id: u8,
    /// Reserved for future flags (split orientation, pinned state, etc.).
    pub(crate) flags: u32,
    /// Saved normal (pre-zoom) geometry. Valid when FRAME_FLAG_ZOOMED is set.
    pub(crate) normal_x: i32,
    pub(crate) normal_y: i32,
    pub(crate) normal_w: u32,
    pub(crate) normal_h: u32,
}

// ── Chrome Template Model ─────────────────────────────────────────────────────
/// Simple rectangle for chrome geometry.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct Rect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

impl Rect {
    pub(crate) const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Rect { x, y, w, h }
    }

    pub(crate) fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w as i32
            && py >= self.y && py < self.y + self.h as i32
    }
}

/// Describes one Scene for the Atlas overview.
/// Derived from current shell state, not independently mutable.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct SceneDescriptor {
    /// Scene index (0..ATLAS_MAX_SCENES-1).
    pub(crate) scene_id: u32,
    /// Human-readable label (fixed bytes, zero-padded). V1: index-based default.
    pub(crate) label: [u8; ATLAS_LABEL_LEN],
    /// Flags: SCENE_FLAG_*
    pub(crate) flags: u8,
    /// Accent token: index into ATLAS_ACCENT_COLORS (0..ACCENT_COUNT). 0 = clear.
    pub(crate) accent: u8,
    /// Pinned flag: when true, scene survives frame-close operations.
    pub(crate) pinned: bool,
    /// Focused frame_id in this scene, or 0 if none.
    pub(crate) focused_frame_id: u32,
    /// Number of valid entries in frame_ids[].
    pub(crate) frame_count: u8,
    /// Fixed-size array of frame IDs present in this scene.
    pub(crate) frame_ids: [u32; ATLAS_MAX_FRAMES_PER_SCENE],
}

/// Runtime per-scene tracking state managed by silk-shell.
/// Renderer receives only derived surface/display operations.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scene {
    /// Scene flags: SCENE_FLAG_*.
    pub(crate) flags: u8,
    /// Human-readable fixed label, zero-padded.
    pub(crate) label: [u8; ATLAS_LABEL_LEN],
    /// Accent token: index into CUSTOM_TINT_BUNDLES (0..ACCENT_COUNT).
    /// 0 = Clear/default (no accent). Used to differentiate scene chrome.
    pub(crate) accent: u8,
    /// Pinned flag: when true, the scene survives frame-close operations
    /// and is not auto-destroyed when empty. Default false in V1.
    pub(crate) pinned: bool,
}

/// Atlas snapshot: the shell's map of all Scenes, derived from existing state.
/// Produced by atlas_capture_snapshot() after scene switches and layout changes.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AtlasSnapshot {
    /// The currently active scene_id.
    pub(crate) active_scene_id: u32,
    /// Number of valid entries in scenes[] (always ATLAS_MAX_SCENES in V1).
    pub(crate) scene_count: u8,
    /// Descriptors for all scenes, indexed by scene_id.
    pub(crate) scenes: [SceneDescriptor; ATLAS_MAX_SCENES],
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum SpiderwebMode { History, Command }

/// Shell commands exposed via the command palette.
/// Each command routes to an existing SurfaceAction via the normal dispatch path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Command {
    FocusSpindle = 0,
    FocusQuil = 1,
    FocusLinen = 2,
    FocusAtlas = 3,
    FocusBell = 4,
    FocusCollar = 5,
    FocusMesh = 6,
    RestoreMinimized = 7,
    ZoomToggle = 8,
    MinimizeFocused = 9,
    FocusBrowser = 10,
    FocusProgram = 11,
    ShutDown = 12,
    Restart = 13,
    BrightnessUp = 14,
    BrightnessDown = 15,
    PowerSaver = 16,
    PowerBalanced = 17,
    PowerPerformance = 18,
    Sleep = 19,
    ChargeStandard = 20,
    ChargeAdaptive = 21,
    ChargeLimit = 22,
}
