// SPDX-License-Identifier: GPL-3.0-only
//! Self-Hosting `Spindle` Live Terminal, Kitty Graphics, GDB-RSP Debugger &
//! `SXCD` Crash Inspector UI Controller.
//!
//! Designed for `#![no_std]` + `alloc` targets with `#![forbid(unsafe_code)]`
//! and zero external dependencies:
//! - Split-pane UI controller (`SpindleUiController`) supporting `Terminal`,
//!   `GdbDebugger`, and `CrashInspector` panes in single, horizontal, or
//!   vertical split layouts.
//! - Live `Yarn` terminal scrollback + Kitty Graphics inline image placements
//!   (`KittyPlacementView`) with strict memory-cap FIFO eviction and viewport
//!   scroll clipping.
//! - OSC 8 clickable hyperlink focus navigation with strict URI scheme safety
//!   checks (rejects `javascript:`, `vbscript:`, `data:`, `file:`, control
//!   characters) and `Collar` capability-gated routing to `Kaleidoscope`,
//!   `Quil`, or `Linen`.
//! - Interactive GDB-RSP debugger view managing breakpoints/watchpoints,
//!   register diff highlighting, source-line stepping context, and framed
//!   `$payload#xx` RSP wire commands.
//! - 1-click `SXCD` v1 crash-dump ingestion with IEEE CRC-32 validation,
//!   x86_64 fault classification, symbol resolution, and privacy-sanitized
//!   report export (raw stack bytes stripped; user home paths and bearer/token
//!   credentials redacted).
//! - Canonical SexOS UI terminology throughout (`Spindle`, `Yarn`, `Silk`,
//!   `Collar`, `Kaleidoscope`, `Quil`, `Linen`, `Graft`, `Prune`, `Hotswap`,
//!   `Reboot`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

/// Default Kitty Graphics placement memory budget (16 MiB).
pub const DEFAULT_KITTY_MEMORY_CAP_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of concurrent Kitty inline image placements.
pub const MAX_KITTY_PLACEMENTS: usize = 128;

/// Maximum number of retained terminal scrollback lines.
pub const MAX_TERMINAL_LINES: usize = 1024;

/// Maximum number of tracked OSC 8 hyperlinks in the terminal buffer.
pub const MAX_OSC8_LINKS: usize = 256;

/// Maximum URI length accepted for an OSC 8 hyperlink.
pub const MAX_URI_LEN: usize = 2048;

/// Maximum number of GDB-RSP breakpoints/watchpoints tracked by the debugger pane.
pub const MAX_GDB_BREAKPOINTS: usize = 256;

/// Maximum number of source context lines shown in the GDB-RSP debugger pane.
pub const MAX_SOURCE_LINES: usize = 512;

/// Minimum split ratio percentage for a split pane.
pub const MIN_SPLIT_RATIO_PCT: u8 = 20;

/// Maximum split ratio percentage for a split pane.
pub const MAX_SPLIT_RATIO_PCT: u8 = 80;

// ── SXCD v1 binary format constants (aligned with crash_dump_analyzer.rs) ────
pub const SXCD_MAGIC: [u8; 4] = *b"SXCD";
pub const SXCD_VERSION: u16 = 1;
pub const SXCD_HEADER_FIXED_LEN: usize = 96;
pub const SXCD_MAX_FRAMES: usize = 64;
pub const SXCD_MAX_SYMBOLS: usize = 1024;
pub const SXCD_MAX_ORGAN_NAME_LEN: usize = 128;
pub const SXCD_MAX_DIAGNOSTIC_NOTE_LEN: usize = 2048;
pub const SXCD_MAX_SYMBOL_NAME_LEN: usize = 256;
pub const SXCD_MAX_RAW_STACK_BYTES: usize = 4096;
const SXCD_FLAG_IS_KERNEL: u16 = 1 << 0;
const SXCD_NULL_PAGE_LIMIT: u64 = 0x1000;
const SXCD_VECTOR_DIVIDE_ERROR: u8 = 0;
const SXCD_VECTOR_GENERAL_PROTECTION: u8 = 13;
const SXCD_VECTOR_PAGE_FAULT: u8 = 14;
const SXCD_VECTOR_KERNEL_PANIC: u8 = 0xFF;
const SXCD_PF_ERR_PRESENT: u64 = 1 << 0;
const SXCD_PF_ERR_WRITE: u64 = 1 << 1;
const SXCD_PF_ERR_ID: u64 = 1 << 4;
const SXCD_PF_ERR_PK: u64 = 1 << 5;

/// Canonical SexOS pane modes in Spindle's self-hosting workstation UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneMode {
    /// Live `Yarn` terminal with Kitty inline graphics and OSC 8 links.
    Terminal,
    /// Interactive GDB-RSP debugger (breakpoints, registers, source stepping).
    GdbDebugger,
    /// 1-click `SXCD` v1 crash-dump inspector and sanitized report exporter.
    CrashInspector,
}

impl PaneMode {
    /// Canonical Silk title for this Spindle pane.
    pub const fn title(self) -> &'static str {
        match self {
            PaneMode::Terminal => "Spindle Yarn Terminal",
            PaneMode::GdbDebugger => "Spindle GDB-RSP Debugger",
            PaneMode::CrashInspector => "Spindle SXCD Crash Inspector",
        }
    }

    /// Short canonical tab label.
    pub const fn tab_label(self) -> &'static str {
        match self {
            PaneMode::Terminal => "Yarn",
            PaneMode::GdbDebugger => "GDB-RSP",
            PaneMode::CrashInspector => "SXCD Crash",
        }
    }
}

/// Which side of a split layout currently holds keyboard focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneFocus {
    Primary,
    Secondary,
}

/// Split-pane layout configuration for Spindle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitLayout {
    Single {
        primary: PaneMode,
    },
    Horizontal {
        primary: PaneMode,
        secondary: PaneMode,
        split_ratio_pct: u8,
    },
    Vertical {
        primary: PaneMode,
        secondary: PaneMode,
        split_ratio_pct: u8,
    },
}

impl SplitLayout {
    pub const fn primary_mode(self) -> PaneMode {
        match self {
            SplitLayout::Single { primary }
            | SplitLayout::Horizontal { primary, .. }
            | SplitLayout::Vertical { primary, .. } => primary,
        }
    }

    pub const fn secondary_mode(self) -> Option<PaneMode> {
        match self {
            SplitLayout::Single { .. } => None,
            SplitLayout::Horizontal { secondary, .. } | SplitLayout::Vertical { secondary, .. } => {
                Some(secondary)
            }
        }
    }

    pub const fn is_split(self) -> bool {
        !matches!(self, SplitLayout::Single { .. })
    }
}

/// Pixel/container format of a Kitty Graphics Protocol placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyImageFormat {
    Rgb24,
    Rgba32,
    Png,
}

/// Specification for registering a new Kitty inline image placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KittyPlacementSpec {
    pub image_id: u32,
    pub placement_id: u32,
    /// Absolute terminal line index where the top of the image is anchored.
    pub anchor_line: u32,
    pub grid_col: u16,
    pub width_cols: u16,
    pub height_rows: u16,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub byte_size: usize,
    pub z_index: i32,
    pub format: KittyImageFormat,
}

/// Viewport-clipped view of a Kitty Graphics inline image placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KittyPlacementView {
    pub image_id: u32,
    pub placement_id: u32,
    pub anchor_line: u32,
    pub grid_col: u16,
    pub width_cols: u16,
    pub height_rows: u16,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub byte_size: usize,
    pub z_index: i32,
    pub format: KittyImageFormat,
    /// Row relative to the top of the visible terminal viewport (can be negative when top-clipped).
    pub viewport_row: i32,
    /// Number of top rows clipped above the viewport.
    pub clipped_top_rows: u16,
    /// Number of bottom rows clipped below the viewport.
    pub clipped_bottom_rows: u16,
    /// Number of columns clipped past the right edge of the viewport.
    pub clipped_right_cols: u16,
    /// Whether at least one cell of this placement is currently visible in the viewport.
    pub visible: bool,
}

/// An OSC 8 clickable hyperlink anchored in the terminal scrollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osc8Link {
    pub id: u32,
    pub uri: String,
    pub label: String,
    pub anchor_line: u32,
    pub col_start: u16,
    pub col_end: u16,
}

/// Reason an OSC 8 hyperlink open request was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkRejectReason {
    EmptyOrOversized,
    ControlCharacters,
    ForbiddenScheme(String),
    CollarGrantDenied,
    NoFocusedLink,
}

/// Result of attempting to open a focused OSC 8 hyperlink through `Collar`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkOpenVerdict {
    Allowed {
        uri: String,
        target_organ: &'static str,
        collar_capability: &'static str,
    },
    Denied {
        uri: String,
        reason: LinkRejectReason,
    },
}

/// Breakpoint or watchpoint kind corresponding to GDB-RSP `Z0..Z4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GdbBreakpointKind {
    Software = 0,
    Hardware = 1,
    WriteWatch = 2,
    ReadWatch = 3,
    AccessWatch = 4,
}

/// UI representation of a GDB-RSP breakpoint or watchpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdbBreakpointView {
    pub id: u32,
    pub addr: u64,
    pub kind: GdbBreakpointKind,
    pub size: u32,
    pub enabled: bool,
    pub hit_count: u32,
    pub source_location: Option<String>,
}

/// Architectural register entry in the GDB-RSP debugger pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdbRegisterEntry {
    pub name: String,
    pub value: u64,
    pub changed: bool,
}

/// Source-code line displayed in the GDB-RSP stepping view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdbSourceLine {
    pub file: String,
    pub line: u32,
    pub addr: u64,
    pub text: String,
    pub is_current: bool,
    pub has_breakpoint: bool,
}

/// High-level GDB-RSP target execution state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GdbSessionState {
    Disconnected,
    Running,
    Stopped {
        signal: u8,
        thread_id: u32,
        reason: String,
    },
}

/// Snapshot of the GDB-RSP debugger pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdbDebuggerView {
    pub target_organ: String,
    pub state: GdbSessionState,
    pub pc: u64,
    pub sp: u64,
    pub bp: u64,
    pub step_count: u64,
    pub breakpoints: Vec<GdbBreakpointView>,
    pub registers: Vec<GdbRegisterEntry>,
    pub source_lines: Vec<GdbSourceLine>,
    pub pending_rsp_packets: Vec<String>,
}

/// Fault classification mirrored from `SXCD` v1 x86_64 crash dumps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrashFaultKind {
    NullPointerDeref,
    PkuProtectionKeyViolation,
    StackGuardOverflow,
    NxExecutionFault,
    WriteToReadOnly,
    DivideByZero,
    GeneralProtection,
    KernelPanic,
    UnknownFault { vector: u8, error_code: u64 },
}

impl CrashFaultKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            CrashFaultKind::NullPointerDeref => "NullPointerDeref",
            CrashFaultKind::PkuProtectionKeyViolation => "PkuProtectionKeyViolation",
            CrashFaultKind::StackGuardOverflow => "StackGuardOverflow",
            CrashFaultKind::NxExecutionFault => "NxExecutionFault",
            CrashFaultKind::WriteToReadOnly => "WriteToReadOnly",
            CrashFaultKind::DivideByZero => "DivideByZero",
            CrashFaultKind::GeneralProtection => "GeneralProtection",
            CrashFaultKind::KernelPanic => "KernelPanic",
            CrashFaultKind::UnknownFault { .. } => "UnknownFault",
        }
    }
}

/// Symbolized frame in the `SXCD` crash inspector view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashFrameView {
    pub index: usize,
    pub ip: u64,
    pub bp: u64,
    pub sp: u64,
    pub module_name: Option<String>,
    pub symbol_name: Option<String>,
    pub symbol_offset: u64,
}

/// Architectural x86_64 register frame from an `SXCD` v1 crash dump.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrashRegisterFrame {
    pub rip: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub cr2: u64,
    pub error_code: u64,
    pub pkru: u32,
    pub rflags: u64,
}

/// Privacy-sanitized crash inspector view produced by 1-click `SXCD` ingestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashInspectorView {
    pub loaded: bool,
    pub pid: u32,
    pub pd_id: u32,
    pub organ_name: String,
    pub is_kernel: bool,
    pub timestamp_ns: u64,
    pub fault: Option<CrashFaultKind>,
    pub registers: CrashRegisterFrame,
    pub backtrace: Vec<CrashFrameView>,
    pub sanitized_note: String,
    pub raw_stack_bytes_stripped: usize,
    pub redactions_applied: usize,
    pub exported_report: Option<String>,
}

impl Default for CrashInspectorView {
    fn default() -> Self {
        Self {
            loaded: false,
            pid: 0,
            pd_id: 0,
            organ_name: String::new(),
            is_kernel: false,
            timestamp_ns: 0,
            fault: None,
            registers: CrashRegisterFrame::default(),
            backtrace: Vec::new(),
            sanitized_note: String::new(),
            raw_stack_bytes_stripped: 0,
            redactions_applied: 0,
            exported_report: None,
        }
    }
}

/// Errors returned by `SpindleUiController::dispatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpindleUiError {
    /// A single Kitty image placement exceeded the configured total memory cap.
    KittyMemoryLimitExceeded { requested: usize, cap: usize },
    /// Kitty placement dimensions were zero.
    InvalidKittyGeometry,
    /// Breakpoint already exists at `(kind, addr)`.
    DuplicateBreakpoint,
    /// Breakpoint ID was not found.
    BreakpointNotFound(u32),
    /// Breakpoint table reached `MAX_GDB_BREAKPOINTS`.
    BreakpointTableFull,
    /// GDB action requires an attached session.
    GdbNotAttached,
    /// `SXCD` crash dump failed validation or CRC-32 verification.
    CrashDumpInvalid(&'static str),
    /// Export requested before any `SXCD` crash dump was loaded.
    NoCrashDumpLoaded,
}

/// Actions dispatched into `SpindleUiController`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpindleAction {
    // ── Layout & Pane Switching ──────────────────────────────────────────────
    SetPrimaryMode(PaneMode),
    SetSecondaryMode(PaneMode),
    SetHorizontalSplit {
        primary: PaneMode,
        secondary: PaneMode,
        split_ratio_pct: u8,
    },
    SetVerticalSplit {
        primary: PaneMode,
        secondary: PaneMode,
        split_ratio_pct: u8,
    },
    CollapseToSingle(PaneMode),
    ToggleFocus,
    SwapPanes,
    ResizeViewport {
        cols: u16,
        rows: u16,
    },

    // ── Live Terminal & Kitty Graphics ───────────────────────────────────────
    AppendTerminalLine(String),
    ScrollTerminal(i32),
    AddKittyPlacement(KittyPlacementSpec),
    RemoveKittyPlacement {
        image_id: u32,
        placement_id: u32,
    },
    ClearKittyPlacements,

    // ── OSC 8 Hyperlinks & Collar Gate ───────────────────────────────────────
    RegisterOsc8Link {
        uri: String,
        label: String,
        anchor_line: u32,
        col_start: u16,
        col_end: u16,
    },
    FocusNextLink,
    FocusPrevLink,
    FocusLinkById(u32),
    SetCollarLinkGrant(bool),
    OpenFocusedLink,

    // ── Interactive GDB-RSP Debugger ─────────────────────────────────────────
    GdbAttach {
        target_organ: String,
        initial_pc: u64,
        initial_sp: u64,
        initial_bp: u64,
    },
    GdbDetach,
    GdbAddBreakpoint {
        addr: u64,
        kind: GdbBreakpointKind,
        size: u32,
        source_location: Option<String>,
    },
    GdbToggleBreakpoint(u32),
    GdbRemoveBreakpoint(u32),
    GdbStepInstruction,
    GdbContinue,
    GdbApplyStopReply {
        signal: u8,
        thread_id: u32,
        pc: u64,
        sp: u64,
        bp: u64,
        reason: String,
    },
    GdbUpdateRegisters(Vec<(String, u64)>),
    GdbLoadSourceContext(Vec<GdbSourceLine>),
    GdbDrainPendingPackets,

    // ── 1-Click SXCD v1 Crash Inspector ──────────────────────────────────────
    LoadSxcdCrashDump(Vec<u8>),
    ExportSanitizedCrashReport,
    ClearCrashInspector,
}

/// Side-effect/outcome returned by `SpindleUiController::dispatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpindleDispatchOutcome {
    Ack,
    KittyEvicted {
        evicted_count: usize,
        evicted_bytes: usize,
    },
    LinkOpen(LinkOpenVerdict),
    GdbBreakpointCreated(u32),
    GdbPacketsDrained(Vec<String>),
    CrashDumpLoaded {
        fault: CrashFaultKind,
        raw_stack_bytes_stripped: usize,
        redactions_applied: usize,
    },
    CrashReportExported(String),
}

/// Complete renderable snapshot of Spindle's multi-pane UI state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpindleSnapshot {
    pub window_title: String,
    pub layout: SplitLayout,
    pub focus: PaneFocus,
    pub viewport_cols: u16,
    pub viewport_rows: u16,
    pub primary_header: String,
    pub secondary_header: Option<String>,
    pub toolbar_labels: Vec<&'static str>,
    pub status_bar: String,
    pub visible_terminal_lines: Vec<String>,
    pub total_terminal_lines: usize,
    pub terminal_scroll_offset: u32,
    pub kitty_placements: Vec<KittyPlacementView>,
    pub kitty_memory_used_bytes: usize,
    pub kitty_memory_cap_bytes: usize,
    pub kitty_evictions_total: u64,
    pub osc8_links: Vec<Osc8Link>,
    pub focused_link_id: Option<u32>,
    pub collar_link_open_granted: bool,
    pub last_link_verdict: Option<LinkOpenVerdict>,
    pub gdb: GdbDebuggerView,
    pub crash: CrashInspectorView,
}

impl SpindleSnapshot {
    /// Collects all user-facing UI strings in this snapshot for canonical
    /// SexOS terminology auditing.
    pub fn collect_ui_strings(&self) -> Vec<&str> {
        let mut out = Vec::new();
        out.push(self.window_title.as_str());
        out.push(self.primary_header.as_str());
        if let Some(ref sec) = self.secondary_header {
            out.push(sec.as_str());
        }
        for &lbl in &self.toolbar_labels {
            out.push(lbl);
        }
        out.push(self.status_bar.as_str());
        if let Some(ref report) = self.crash.exported_report {
            out.push(report.as_str());
        }
        out
    }
}

/// Audits a UI string against canonical SexOS terminology rules from
/// `docs/DESIGN_GUARDRAILS.md`.
///
/// Rejects forbidden legacy words (`install`, `uninstall`, `inject`,
/// `hotwire`, `restart`) as standalone ASCII words.
pub fn audit_canonical_ui_terms(text: &str) -> Result<(), &'static str> {
    const FORBIDDEN: [&str; 5] = ["install", "uninstall", "inject", "hotwire", "restart"];
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for &word in &FORBIDDEN {
        let wb = word.as_bytes();
        if wb.len() > bytes.len() {
            continue;
        }
        let mut i = 0usize;
        while i + wb.len() <= bytes.len() {
            if &bytes[i..i + wb.len()] == wb {
                let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
                let right_ok =
                    i + wb.len() == bytes.len() || !bytes[i + wb.len()].is_ascii_alphanumeric();
                if left_ok && right_ok {
                    return Err(word);
                }
            }
            i += 1;
        }
    }
    Ok(())
}

/// Self-hosting Spindle UI controller managing split panes, Kitty graphics,
/// OSC 8 Collar-checked hyperlinks, GDB-RSP debugging, and `SXCD` crash inspection.
#[derive(Clone, Debug)]
pub struct SpindleUiController {
    layout: SplitLayout,
    focus: PaneFocus,
    viewport_cols: u16,
    viewport_rows: u16,
    status_bar: String,

    // Terminal + Kitty Graphics
    terminal_lines: Vec<String>,
    terminal_scroll_offset: u32,
    kitty_placements: Vec<KittyPlacementSpec>,
    kitty_memory_used_bytes: usize,
    kitty_memory_cap_bytes: usize,
    kitty_evictions_total: u64,

    // OSC 8 Hyperlinks + Collar gate
    osc8_links: Vec<Osc8Link>,
    next_link_id: u32,
    focused_link_idx: Option<usize>,
    collar_link_open_granted: bool,
    last_link_verdict: Option<LinkOpenVerdict>,

    // GDB-RSP Debugger
    gdb_target_organ: String,
    gdb_state: GdbSessionState,
    gdb_pc: u64,
    gdb_sp: u64,
    gdb_bp: u64,
    gdb_step_count: u64,
    gdb_breakpoints: Vec<GdbBreakpointView>,
    gdb_next_bp_id: u32,
    gdb_registers: Vec<GdbRegisterEntry>,
    gdb_source_lines: Vec<GdbSourceLine>,
    gdb_pending_packets: Vec<String>,

    // SXCD Crash Inspector
    crash: CrashInspectorView,
}

impl Default for SpindleUiController {
    fn default() -> Self {
        Self::new(120, 36)
    }
}

impl SpindleUiController {
    /// Creates a new `SpindleUiController` with the default 16 MiB Kitty memory cap.
    pub fn new(viewport_cols: u16, viewport_rows: u16) -> Self {
        Self::with_kitty_memory_cap(viewport_cols, viewport_rows, DEFAULT_KITTY_MEMORY_CAP_BYTES)
    }

    /// Creates a new `SpindleUiController` with an explicit Kitty Graphics memory cap.
    pub fn with_kitty_memory_cap(
        viewport_cols: u16,
        viewport_rows: u16,
        kitty_memory_cap_bytes: usize,
    ) -> Self {
        Self {
            layout: SplitLayout::Single {
                primary: PaneMode::Terminal,
            },
            focus: PaneFocus::Primary,
            viewport_cols: viewport_cols.max(20),
            viewport_rows: viewport_rows.max(6),
            status_bar: String::from("Spindle Yarn ready | Silk split-pane | Collar active"),
            terminal_lines: Vec::new(),
            terminal_scroll_offset: 0,
            kitty_placements: Vec::new(),
            kitty_memory_used_bytes: 0,
            kitty_memory_cap_bytes: kitty_memory_cap_bytes.max(1024),
            kitty_evictions_total: 0,
            osc8_links: Vec::new(),
            next_link_id: 1,
            focused_link_idx: None,
            collar_link_open_granted: false,
            last_link_verdict: None,
            gdb_target_organ: String::new(),
            gdb_state: GdbSessionState::Disconnected,
            gdb_pc: 0,
            gdb_sp: 0,
            gdb_bp: 0,
            gdb_step_count: 0,
            gdb_breakpoints: Vec::new(),
            gdb_next_bp_id: 1,
            gdb_registers: Vec::new(),
            gdb_source_lines: Vec::new(),
            gdb_pending_packets: Vec::new(),
            crash: CrashInspectorView::default(),
        }
    }

    /// Returns the currently focused `PaneMode`.
    pub fn focused_mode(&self) -> PaneMode {
        match (self.focus, self.layout.secondary_mode()) {
            (PaneFocus::Secondary, Some(sec)) => sec,
            _ => self.layout.primary_mode(),
        }
    }

    /// Dispatches a `SpindleAction` and updates controller state deterministically.
    pub fn dispatch(
        &mut self,
        action: SpindleAction,
    ) -> Result<SpindleDispatchOutcome, SpindleUiError> {
        match action {
            SpindleAction::SetPrimaryMode(mode) => {
                self.layout = match self.layout {
                    SplitLayout::Single { .. } => SplitLayout::Single { primary: mode },
                    SplitLayout::Horizontal {
                        secondary,
                        split_ratio_pct,
                        ..
                    } => SplitLayout::Horizontal {
                        primary: mode,
                        secondary,
                        split_ratio_pct,
                    },
                    SplitLayout::Vertical {
                        secondary,
                        split_ratio_pct,
                        ..
                    } => SplitLayout::Vertical {
                        primary: mode,
                        secondary,
                        split_ratio_pct,
                    },
                };
                self.status_bar = format!("Spindle primary pane switched to {}", mode.title());
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::SetSecondaryMode(mode) => {
                self.layout = match self.layout {
                    SplitLayout::Single { primary } => SplitLayout::Vertical {
                        primary,
                        secondary: mode,
                        split_ratio_pct: 50,
                    },
                    SplitLayout::Horizontal {
                        primary,
                        split_ratio_pct,
                        ..
                    } => SplitLayout::Horizontal {
                        primary,
                        secondary: mode,
                        split_ratio_pct,
                    },
                    SplitLayout::Vertical {
                        primary,
                        split_ratio_pct,
                        ..
                    } => SplitLayout::Vertical {
                        primary,
                        secondary: mode,
                        split_ratio_pct,
                    },
                };
                self.status_bar = format!("Spindle secondary pane switched to {}", mode.title());
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::SetHorizontalSplit {
                primary,
                secondary,
                split_ratio_pct,
            } => {
                let ratio = split_ratio_pct.clamp(MIN_SPLIT_RATIO_PCT, MAX_SPLIT_RATIO_PCT);
                self.layout = SplitLayout::Horizontal {
                    primary,
                    secondary,
                    split_ratio_pct: ratio,
                };
                self.status_bar = format!(
                    "Spindle Silk horizontal split: {} ({}%) | {}",
                    primary.tab_label(),
                    ratio,
                    secondary.tab_label()
                );
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::SetVerticalSplit {
                primary,
                secondary,
                split_ratio_pct,
            } => {
                let ratio = split_ratio_pct.clamp(MIN_SPLIT_RATIO_PCT, MAX_SPLIT_RATIO_PCT);
                self.layout = SplitLayout::Vertical {
                    primary,
                    secondary,
                    split_ratio_pct: ratio,
                };
                self.status_bar = format!(
                    "Spindle Silk vertical split: {} ({}%) | {}",
                    primary.tab_label(),
                    ratio,
                    secondary.tab_label()
                );
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::CollapseToSingle(mode) => {
                self.layout = SplitLayout::Single { primary: mode };
                self.focus = PaneFocus::Primary;
                self.status_bar = format!("Spindle single pane: {}", mode.title());
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::ToggleFocus => {
                if self.layout.is_split() {
                    self.focus = match self.focus {
                        PaneFocus::Primary => PaneFocus::Secondary,
                        PaneFocus::Secondary => PaneFocus::Primary,
                    };
                } else {
                    self.focus = PaneFocus::Primary;
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::SwapPanes => {
                self.layout = match self.layout {
                    SplitLayout::Single { primary } => SplitLayout::Single { primary },
                    SplitLayout::Horizontal {
                        primary,
                        secondary,
                        split_ratio_pct,
                    } => SplitLayout::Horizontal {
                        primary: secondary,
                        secondary: primary,
                        split_ratio_pct,
                    },
                    SplitLayout::Vertical {
                        primary,
                        secondary,
                        split_ratio_pct,
                    } => SplitLayout::Vertical {
                        primary: secondary,
                        secondary: primary,
                        split_ratio_pct,
                    },
                };
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::ResizeViewport { cols, rows } => {
                self.viewport_cols = cols.max(20);
                self.viewport_rows = rows.max(6);
                self.clamp_scroll_offset();
                Ok(SpindleDispatchOutcome::Ack)
            }

            // ── Terminal & Kitty Graphics ────────────────────────────────────
            SpindleAction::AppendTerminalLine(line) => {
                if self.terminal_lines.len() >= MAX_TERMINAL_LINES {
                    self.terminal_lines.remove(0);
                }
                self.terminal_lines.push(line);
                self.clamp_scroll_offset();
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::ScrollTerminal(delta) => {
                let max_offset = self.max_scroll_offset();
                if delta >= 0 {
                    self.terminal_scroll_offset = self
                        .terminal_scroll_offset
                        .saturating_add(delta as u32)
                        .min(max_offset);
                } else {
                    let sub = delta.unsigned_abs();
                    self.terminal_scroll_offset = self.terminal_scroll_offset.saturating_sub(sub);
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::AddKittyPlacement(spec) => self.add_kitty_placement(spec),
            SpindleAction::RemoveKittyPlacement {
                image_id,
                placement_id,
            } => {
                if let Some(idx) = self.kitty_placements.iter().position(|p| {
                    p.image_id == image_id && p.placement_id == placement_id
                }) {
                    let removed = self.kitty_placements.remove(idx);
                    self.kitty_memory_used_bytes = self
                        .kitty_memory_used_bytes
                        .saturating_sub(removed.byte_size);
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::ClearKittyPlacements => {
                self.kitty_placements.clear();
                self.kitty_memory_used_bytes = 0;
                Ok(SpindleDispatchOutcome::Ack)
            }

            // ── OSC 8 Hyperlinks & Collar Gate ───────────────────────────────
            SpindleAction::RegisterOsc8Link {
                uri,
                label,
                anchor_line,
                col_start,
                col_end,
            } => {
                if self.osc8_links.len() >= MAX_OSC8_LINKS {
                    self.osc8_links.remove(0);
                    if let Some(idx) = self.focused_link_idx {
                        self.focused_link_idx = if idx == 0 {
                            if self.osc8_links.is_empty() {
                                None
                            } else {
                                Some(0)
                            }
                        } else {
                            Some(idx - 1)
                        };
                    }
                }
                let id = self.next_link_id;
                self.next_link_id = self.next_link_id.saturating_add(1);
                self.osc8_links.push(Osc8Link {
                    id,
                    uri,
                    label,
                    anchor_line,
                    col_start,
                    col_end,
                });
                if self.focused_link_idx.is_none() {
                    self.focused_link_idx = Some(self.osc8_links.len() - 1);
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::FocusNextLink => {
                if !self.osc8_links.is_empty() {
                    self.focused_link_idx = Some(match self.focused_link_idx {
                        Some(idx) => (idx + 1) % self.osc8_links.len(),
                        None => 0,
                    });
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::FocusPrevLink => {
                if !self.osc8_links.is_empty() {
                    self.focused_link_idx = Some(match self.focused_link_idx {
                        Some(0) | None => self.osc8_links.len() - 1,
                        Some(idx) => idx - 1,
                    });
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::FocusLinkById(id) => {
                if let Some(idx) = self.osc8_links.iter().position(|l| l.id == id) {
                    self.focused_link_idx = Some(idx);
                }
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::SetCollarLinkGrant(granted) => {
                self.collar_link_open_granted = granted;
                self.status_bar = if granted {
                    String::from("Collar link-open grant active for Kaleidoscope/Quil/Linen")
                } else {
                    String::from("Collar link-open grant pruned")
                };
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::OpenFocusedLink => {
                let verdict = self.evaluate_focused_link_open();
                self.last_link_verdict = Some(verdict.clone());
                self.status_bar = match &verdict {
                    LinkOpenVerdict::Allowed {
                        target_organ,
                        collar_capability,
                        ..
                    } => format!(
                        "Collar approved OSC 8 open -> {} ({})",
                        target_organ, collar_capability
                    ),
                    LinkOpenVerdict::Denied { reason, .. } => {
                        format!("Collar blocked OSC 8 link: {:?}", reason)
                    }
                };
                Ok(SpindleDispatchOutcome::LinkOpen(verdict))
            }

            // ── GDB-RSP Debugger ─────────────────────────────────────────────
            SpindleAction::GdbAttach {
                target_organ,
                initial_pc,
                initial_sp,
                initial_bp,
            } => {
                self.gdb_target_organ = target_organ.clone();
                self.gdb_pc = initial_pc;
                self.gdb_sp = initial_sp;
                self.gdb_bp = initial_bp;
                self.gdb_step_count = 0;
                self.gdb_state = GdbSessionState::Stopped {
                    signal: 5,
                    thread_id: 1,
                    reason: String::from("attached"),
                };
                self.gdb_pending_packets
                    .push(encode_rsp_packet("qSupported:multiprocess+;swbreak+;hwbreak+"));
                self.gdb_pending_packets.push(encode_rsp_packet("g"));
                self.refresh_source_markers();
                self.status_bar = format!(
                    "GDB-RSP attached to organ {} at RIP={:#018x}",
                    target_organ, initial_pc
                );
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbDetach => {
                self.gdb_state = GdbSessionState::Disconnected;
                self.gdb_pending_packets.push(encode_rsp_packet("D"));
                self.status_bar = String::from("GDB-RSP session detached");
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbAddBreakpoint {
                addr,
                kind,
                size,
                source_location,
            } => {
                if self
                    .gdb_breakpoints
                    .iter()
                    .any(|bp| bp.addr == addr && bp.kind == kind)
                {
                    return Err(SpindleUiError::DuplicateBreakpoint);
                }
                if self.gdb_breakpoints.len() >= MAX_GDB_BREAKPOINTS {
                    return Err(SpindleUiError::BreakpointTableFull);
                }
                let id = self.gdb_next_bp_id;
                self.gdb_next_bp_id = self.gdb_next_bp_id.saturating_add(1);
                self.gdb_breakpoints.push(GdbBreakpointView {
                    id,
                    addr,
                    kind,
                    size,
                    enabled: true,
                    hit_count: 0,
                    source_location,
                });
                let payload = format!("Z{},{:x},{:x}", kind as u8, addr, size);
                self.gdb_pending_packets.push(encode_rsp_packet(&payload));
                self.refresh_source_markers();
                self.status_bar = format!("GDB-RSP breakpoint #{} grafted at {:#018x}", id, addr);
                Ok(SpindleDispatchOutcome::GdbBreakpointCreated(id))
            }
            SpindleAction::GdbToggleBreakpoint(id) => {
                let bp = self
                    .gdb_breakpoints
                    .iter_mut()
                    .find(|b| b.id == id)
                    .ok_or(SpindleUiError::BreakpointNotFound(id))?;
                bp.enabled = !bp.enabled;
                let op = if bp.enabled { 'Z' } else { 'z' };
                let payload = format!("{}{},{:x},{:x}", op, bp.kind as u8, bp.addr, bp.size);
                self.gdb_pending_packets.push(encode_rsp_packet(&payload));
                self.refresh_source_markers();
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbRemoveBreakpoint(id) => {
                let idx = self
                    .gdb_breakpoints
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or(SpindleUiError::BreakpointNotFound(id))?;
                let removed = self.gdb_breakpoints.remove(idx);
                let payload = format!(
                    "z{},{:x},{:x}",
                    removed.kind as u8, removed.addr, removed.size
                );
                self.gdb_pending_packets.push(encode_rsp_packet(&payload));
                self.refresh_source_markers();
                self.status_bar = format!(
                    "GDB-RSP breakpoint #{} pruned at {:#018x}",
                    removed.id, removed.addr
                );
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbStepInstruction => {
                if self.gdb_state == GdbSessionState::Disconnected {
                    return Err(SpindleUiError::GdbNotAttached);
                }
                self.gdb_step_count = self.gdb_step_count.saturating_add(1);
                self.gdb_state = GdbSessionState::Running;
                self.gdb_pending_packets.push(encode_rsp_packet("vCont;s"));
                self.status_bar = format!("GDB-RSP single-step #{}", self.gdb_step_count);
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbContinue => {
                if self.gdb_state == GdbSessionState::Disconnected {
                    return Err(SpindleUiError::GdbNotAttached);
                }
                self.gdb_state = GdbSessionState::Running;
                self.gdb_pending_packets.push(encode_rsp_packet("vCont;c"));
                self.status_bar = String::from("GDB-RSP target running");
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbApplyStopReply {
                signal,
                thread_id,
                pc,
                sp,
                bp,
                reason,
            } => {
                self.gdb_pc = pc;
                self.gdb_sp = sp;
                self.gdb_bp = bp;
                self.gdb_state = GdbSessionState::Stopped {
                    signal,
                    thread_id,
                    reason: reason.clone(),
                };
                for b in &mut self.gdb_breakpoints {
                    if b.enabled && b.addr == pc {
                        b.hit_count = b.hit_count.saturating_add(1);
                    }
                }
                self.gdb_pending_packets.push(encode_rsp_packet("g"));
                self.refresh_source_markers();
                self.status_bar = format!(
                    "GDB-RSP stopped (sig={}, tid={}) at RIP={:#018x}: {}",
                    signal, thread_id, pc, reason
                );
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbUpdateRegisters(new_regs) => {
                let mut updated = Vec::with_capacity(new_regs.len());
                for (name, value) in new_regs {
                    let prev = self
                        .gdb_registers
                        .iter()
                        .find(|r| r.name == name)
                        .map(|r| r.value);
                    let changed = prev.is_some_and(|old| old != value);
                    if name == "rip" {
                        self.gdb_pc = value;
                    } else if name == "rsp" {
                        self.gdb_sp = value;
                    } else if name == "rbp" {
                        self.gdb_bp = value;
                    }
                    updated.push(GdbRegisterEntry {
                        name,
                        value,
                        changed,
                    });
                }
                self.gdb_registers = updated;
                self.refresh_source_markers();
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbLoadSourceContext(lines) => {
                self.gdb_source_lines = lines.into_iter().take(MAX_SOURCE_LINES).collect();
                self.refresh_source_markers();
                Ok(SpindleDispatchOutcome::Ack)
            }
            SpindleAction::GdbDrainPendingPackets => {
                let drained = core::mem::take(&mut self.gdb_pending_packets);
                Ok(SpindleDispatchOutcome::GdbPacketsDrained(drained))
            }

            // ── 1-Click SXCD v1 Crash Inspector ──────────────────────────────
            SpindleAction::LoadSxcdCrashDump(bytes) => {
                let view = parse_and_sanitize_sxcd(&bytes)?;
                let fault = view
                    .fault
                    .clone()
                    .unwrap_or(CrashFaultKind::UnknownFault {
                        vector: 0,
                        error_code: 0,
                    });
                let stripped = view.raw_stack_bytes_stripped;
                let redactions = view.redactions_applied;
                self.crash = view;

                // 1-click switch: surface CrashInspector in the active pane.
                if self.layout.is_split() {
                    self.layout = match self.layout {
                        SplitLayout::Horizontal {
                            primary,
                            split_ratio_pct,
                            ..
                        } => SplitLayout::Horizontal {
                            primary,
                            secondary: PaneMode::CrashInspector,
                            split_ratio_pct,
                        },
                        SplitLayout::Vertical {
                            primary,
                            split_ratio_pct,
                            ..
                        } => SplitLayout::Vertical {
                            primary,
                            secondary: PaneMode::CrashInspector,
                            split_ratio_pct,
                        },
                        SplitLayout::Single { .. } => SplitLayout::Single {
                            primary: PaneMode::CrashInspector,
                        },
                    };
                    self.focus = PaneFocus::Secondary;
                } else {
                    self.layout = SplitLayout::Single {
                        primary: PaneMode::CrashInspector,
                    };
                    self.focus = PaneFocus::Primary;
                }

                self.status_bar = format!(
                    "SXCD v1 loaded: {} (stripped {} stack B, {} redactions)",
                    fault.as_str(),
                    stripped,
                    redactions
                );
                Ok(SpindleDispatchOutcome::CrashDumpLoaded {
                    fault,
                    raw_stack_bytes_stripped: stripped,
                    redactions_applied: redactions,
                })
            }
            SpindleAction::ExportSanitizedCrashReport => {
                if !self.crash.loaded {
                    return Err(SpindleUiError::NoCrashDumpLoaded);
                }
                let report = format_sanitized_crash_report(&self.crash);
                self.crash.exported_report = Some(report.clone());
                self.status_bar = String::from(
                    "Spindle exported privacy-sanitized SXCD crash report to Linen",
                );
                Ok(SpindleDispatchOutcome::CrashReportExported(report))
            }
            SpindleAction::ClearCrashInspector => {
                self.crash = CrashInspectorView::default();
                self.status_bar = String::from("Spindle SXCD crash inspector cleared");
                Ok(SpindleDispatchOutcome::Ack)
            }
        }
    }

    /// Produces a deterministic renderable `SpindleSnapshot` for Silk / Spindle.
    pub fn snapshot(&self) -> SpindleSnapshot {
        let primary_mode = self.layout.primary_mode();
        let secondary_mode = self.layout.secondary_mode();
        let (term_cols, term_rows) = self.terminal_pane_dimensions();

        let total_lines = self.terminal_lines.len();
        let vis_rows = term_rows as usize;
        let end_line = total_lines.saturating_sub(self.terminal_scroll_offset as usize);
        let start_line = end_line.saturating_sub(vis_rows);
        let visible_terminal_lines = self.terminal_lines[start_line..end_line].to_vec();

        let kitty_placements = self
            .kitty_placements
            .iter()
            .map(|p| compute_kitty_viewport_clip(p, start_line as u32, term_cols, term_rows))
            .collect();

        let focused_link_id = self
            .focused_link_idx
            .and_then(|idx| self.osc8_links.get(idx))
            .map(|l| l.id);

        let primary_header = format!(
            "[{}] {}",
            if self.focus == PaneFocus::Primary {
                "ACTIVE"
            } else {
                "IDLE"
            },
            primary_mode.title()
        );
        let secondary_header = secondary_mode.map(|m| {
            format!(
                "[{}] {}",
                if self.focus == PaneFocus::Secondary {
                    "ACTIVE"
                } else {
                    "IDLE"
                },
                m.title()
            )
        });

        SpindleSnapshot {
            window_title: String::from("Spindle — SexOS Yarn, GDB-RSP & SXCD Workstation"),
            layout: self.layout,
            focus: self.focus,
            viewport_cols: self.viewport_cols,
            viewport_rows: self.viewport_rows,
            primary_header,
            secondary_header,
            toolbar_labels: alloc::vec![
                "Yarn",
                "GDB-RSP",
                "SXCD Crash",
                "Split Silk",
                "Graft Breakpoint",
                "Prune Breakpoint",
                "Collar Grant",
                "Export Linen",
            ],
            status_bar: self.status_bar.clone(),
            visible_terminal_lines,
            total_terminal_lines: total_lines,
            terminal_scroll_offset: self.terminal_scroll_offset,
            kitty_placements,
            kitty_memory_used_bytes: self.kitty_memory_used_bytes,
            kitty_memory_cap_bytes: self.kitty_memory_cap_bytes,
            kitty_evictions_total: self.kitty_evictions_total,
            osc8_links: self.osc8_links.clone(),
            focused_link_id,
            collar_link_open_granted: self.collar_link_open_granted,
            last_link_verdict: self.last_link_verdict.clone(),
            gdb: GdbDebuggerView {
                target_organ: self.gdb_target_organ.clone(),
                state: self.gdb_state.clone(),
                pc: self.gdb_pc,
                sp: self.gdb_sp,
                bp: self.gdb_bp,
                step_count: self.gdb_step_count,
                breakpoints: self.gdb_breakpoints.clone(),
                registers: self.gdb_registers.clone(),
                source_lines: self.gdb_source_lines.clone(),
                pending_rsp_packets: self.gdb_pending_packets.clone(),
            },
            crash: self.crash.clone(),
        }
    }

    // ── Internal helpers ─────────────────────────────────────────────────────

    fn terminal_pane_dimensions(&self) -> (u16, u16) {
        // Reserve 2 rows for header + status bar.
        let usable_rows = self.viewport_rows.saturating_sub(2).max(1);
        match self.layout {
            SplitLayout::Single { .. } => (self.viewport_cols, usable_rows),
            SplitLayout::Horizontal {
                primary,
                split_ratio_pct,
                ..
            } => {
                let pct = if primary == PaneMode::Terminal {
                    split_ratio_pct as u32
                } else {
                    (100 - split_ratio_pct) as u32
                };
                let rows = ((usable_rows as u32 * pct) / 100).max(1) as u16;
                (self.viewport_cols, rows)
            }
            SplitLayout::Vertical {
                primary,
                split_ratio_pct,
                ..
            } => {
                let pct = if primary == PaneMode::Terminal {
                    split_ratio_pct as u32
                } else {
                    (100 - split_ratio_pct) as u32
                };
                let cols = ((self.viewport_cols as u32 * pct) / 100).max(10) as u16;
                (cols, usable_rows)
            }
        }
    }

    fn max_scroll_offset(&self) -> u32 {
        let (_, term_rows) = self.terminal_pane_dimensions();
        self.terminal_lines
            .len()
            .saturating_sub(term_rows as usize) as u32
    }

    fn clamp_scroll_offset(&mut self) {
        let max_off = self.max_scroll_offset();
        if self.terminal_scroll_offset > max_off {
            self.terminal_scroll_offset = max_off;
        }
    }

    fn add_kitty_placement(
        &mut self,
        spec: KittyPlacementSpec,
    ) -> Result<SpindleDispatchOutcome, SpindleUiError> {
        if spec.width_cols == 0
            || spec.height_rows == 0
            || spec.pixel_width == 0
            || spec.pixel_height == 0
        {
            return Err(SpindleUiError::InvalidKittyGeometry);
        }
        if spec.byte_size > self.kitty_memory_cap_bytes {
            return Err(SpindleUiError::KittyMemoryLimitExceeded {
                requested: spec.byte_size,
                cap: self.kitty_memory_cap_bytes,
            });
        }

        // Replace existing placement with the same (image_id, placement_id) if present.
        if let Some(idx) = self.kitty_placements.iter().position(|p| {
            p.image_id == spec.image_id && p.placement_id == spec.placement_id
        }) {
            let old = self.kitty_placements.remove(idx);
            self.kitty_memory_used_bytes = self
                .kitty_memory_used_bytes
                .saturating_sub(old.byte_size);
        }

        // Evict oldest placements (FIFO) until memory cap and slot cap are satisfied.
        let mut evicted_count = 0usize;
        let mut evicted_bytes = 0usize;
        while !self.kitty_placements.is_empty()
            && (self.kitty_memory_used_bytes.saturating_add(spec.byte_size)
                > self.kitty_memory_cap_bytes
                || self.kitty_placements.len() >= MAX_KITTY_PLACEMENTS)
        {
            let evicted = self.kitty_placements.remove(0);
            self.kitty_memory_used_bytes = self
                .kitty_memory_used_bytes
                .saturating_sub(evicted.byte_size);
            evicted_count += 1;
            evicted_bytes = evicted_bytes.saturating_add(evicted.byte_size);
            self.kitty_evictions_total = self.kitty_evictions_total.saturating_add(1);
        }

        self.kitty_memory_used_bytes = self
            .kitty_memory_used_bytes
            .saturating_add(spec.byte_size);
        self.kitty_placements.push(spec);

        if evicted_count > 0 {
            self.status_bar = format!(
                "Kitty placement added; pruned {} older image(s) ({} B) under cap",
                evicted_count, evicted_bytes
            );
            Ok(SpindleDispatchOutcome::KittyEvicted {
                evicted_count,
                evicted_bytes,
            })
        } else {
            Ok(SpindleDispatchOutcome::Ack)
        }
    }

    fn evaluate_focused_link_open(&self) -> LinkOpenVerdict {
        let Some(idx) = self.focused_link_idx else {
            return LinkOpenVerdict::Denied {
                uri: String::new(),
                reason: LinkRejectReason::NoFocusedLink,
            };
        };
        let Some(link) = self.osc8_links.get(idx) else {
            return LinkOpenVerdict::Denied {
                uri: String::new(),
                reason: LinkRejectReason::NoFocusedLink,
            };
        };

        match validate_osc8_uri(&link.uri) {
            Err(reason) => LinkOpenVerdict::Denied {
                uri: link.uri.clone(),
                reason,
            },
            Ok((target_organ, collar_capability)) => {
                if !self.collar_link_open_granted {
                    return LinkOpenVerdict::Denied {
                        uri: link.uri.clone(),
                        reason: LinkRejectReason::CollarGrantDenied,
                    };
                }
                LinkOpenVerdict::Allowed {
                    uri: link.uri.clone(),
                    target_organ,
                    collar_capability,
                }
            }
        }
    }

    fn refresh_source_markers(&mut self) {
        for line in &mut self.gdb_source_lines {
            line.is_current = line.addr == self.gdb_pc && self.gdb_pc != 0;
            line.has_breakpoint = self
                .gdb_breakpoints
                .iter()
                .any(|bp| bp.enabled && bp.addr == line.addr);
        }
    }
}

/// Validates an OSC 8 URI against SexOS Collar safety policy.
///
/// Allows only `https://`, `http://`, `sex://`, `linen://`, and `quil://`
/// schemes with zero control characters and bounded length. Explicitly rejects
/// `javascript:`, `vbscript:`, `data:`, `blob:`, `file:`, and unknown schemes.
pub fn validate_osc8_uri(uri: &str) -> Result<(&'static str, &'static str), LinkRejectReason> {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URI_LEN {
        return Err(LinkRejectReason::EmptyOrOversized);
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7F || b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return Err(LinkRejectReason::ControlCharacters);
    }

    let Some(colon) = trimmed.find(':') else {
        return Err(LinkRejectReason::ForbiddenScheme(String::from("<missing>")));
    };
    let scheme = trimmed[..colon].to_ascii_lowercase();
    let rest = &trimmed[colon + 1..];

    match scheme.as_str() {
        "https" | "http" => {
            if !rest.starts_with("//") || rest.len() <= 2 {
                return Err(LinkRejectReason::ForbiddenScheme(scheme));
            }
            Ok(("Kaleidoscope", "collar.kaleidoscope.open_uri"))
        }
        "quil" => {
            if !rest.starts_with("//") || rest.len() <= 2 {
                return Err(LinkRejectReason::ForbiddenScheme(scheme));
            }
            Ok(("Quil", "collar.quil.open_source"))
        }
        "linen" | "sex" => {
            if !rest.starts_with("//") || rest.len() <= 2 {
                return Err(LinkRejectReason::ForbiddenScheme(scheme));
            }
            Ok(("Linen", "collar.linen.open_object"))
        }
        _ => Err(LinkRejectReason::ForbiddenScheme(scheme)),
    }
}

/// Computes viewport-relative coordinates and scroll-clipping bounds for a
/// Kitty Graphics inline placement.
pub fn compute_kitty_viewport_clip(
    spec: &KittyPlacementSpec,
    viewport_top_line: u32,
    viewport_cols: u16,
    viewport_rows: u16,
) -> KittyPlacementView {
    let img_top = spec.anchor_line as i64;
    let img_bottom = img_top + spec.height_rows as i64;
    let vp_top = viewport_top_line as i64;
    let vp_bottom = vp_top + viewport_rows as i64;

    let viewport_row = (img_top - vp_top).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let clipped_top = (vp_top - img_top).max(0).min(spec.height_rows as i64) as u16;
    let clipped_bottom = (img_bottom - vp_bottom).max(0).min(spec.height_rows as i64) as u16;

    let img_right = spec.grid_col as u32 + spec.width_cols as u32;
    let clipped_right = img_right
        .saturating_sub(viewport_cols as u32)
        .min(spec.width_cols as u32) as u16;

    let rows_visible = spec
        .height_rows
        .saturating_sub(clipped_top)
        .saturating_sub(clipped_bottom);
    let cols_visible = spec.width_cols.saturating_sub(clipped_right);
    let visible = rows_visible > 0 && cols_visible > 0 && spec.grid_col < viewport_cols;

    KittyPlacementView {
        image_id: spec.image_id,
        placement_id: spec.placement_id,
        anchor_line: spec.anchor_line,
        grid_col: spec.grid_col,
        width_cols: spec.width_cols,
        height_rows: spec.height_rows,
        pixel_width: spec.pixel_width,
        pixel_height: spec.pixel_height,
        byte_size: spec.byte_size,
        z_index: spec.z_index,
        format: spec.format,
        viewport_row,
        clipped_top_rows: clipped_top,
        clipped_bottom_rows: clipped_bottom,
        clipped_right_cols: clipped_right,
        visible,
    }
}

/// Frames a GDB-RSP command payload as `$payload#xx` with modulo-256 hex checksum.
pub fn encode_rsp_packet(payload: &str) -> String {
    let mut cksum: u8 = 0;
    for &b in payload.as_bytes() {
        cksum = cksum.wrapping_add(b);
    }
    format!("${}#{:02x}", payload, cksum)
}

// ── SXCD v1 Ingestion, Fault Classification & Privacy Sanitization ───────────

struct BinCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], SpindleUiError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(SpindleUiError::CrashDumpInvalid("unexpected_eof"))?;
        if end > self.data.len() {
            return Err(SpindleUiError::CrashDumpInvalid("unexpected_eof"));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], SpindleUiError> {
        let slice = self.read_bytes(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, SpindleUiError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, SpindleUiError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, SpindleUiError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, SpindleUiError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str(&mut self, max_len: usize) -> Result<String, SpindleUiError> {
        let len = self.read_u16()? as usize;
        if len > max_len {
            return Err(SpindleUiError::CrashDumpInvalid("string_limit_exceeded"));
        }
        let bytes = self.read_bytes(len)?;
        let s = core::str::from_utf8(bytes)
            .map_err(|_| SpindleUiError::CrashDumpInvalid("invalid_utf8"))?;
        Ok(s.to_string())
    }

    fn read_opt_str(&mut self, max_len: usize) -> Result<Option<String>, SpindleUiError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => self.read_str(max_len).map(Some),
            _ => Err(SpindleUiError::CrashDumpInvalid("invalid_opt_tag")),
        }
    }
}

struct ParsedSymbol {
    module_name: String,
    symbol_name: String,
    base_addr: u64,
    size: u64,
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

fn classify_sxcd_fault(
    vector: u8,
    regs: &CrashRegisterFrame,
    stack_guard_low: u64,
    stack_guard_high: u64,
) -> CrashFaultKind {
    match vector {
        SXCD_VECTOR_KERNEL_PANIC => CrashFaultKind::KernelPanic,
        SXCD_VECTOR_DIVIDE_ERROR => CrashFaultKind::DivideByZero,
        SXCD_VECTOR_GENERAL_PROTECTION => CrashFaultKind::GeneralProtection,
        SXCD_VECTOR_PAGE_FAULT => {
            if regs.error_code & SXCD_PF_ERR_PK != 0 {
                return CrashFaultKind::PkuProtectionKeyViolation;
            }
            if regs.error_code & SXCD_PF_ERR_ID != 0 {
                return CrashFaultKind::NxExecutionFault;
            }
            if stack_guard_low < stack_guard_high {
                let cr2_in = regs.cr2 >= stack_guard_low && regs.cr2 < stack_guard_high;
                let rsp_in = regs.rsp >= stack_guard_low && regs.rsp < stack_guard_high;
                if cr2_in || rsp_in {
                    return CrashFaultKind::StackGuardOverflow;
                }
            }
            if regs.cr2 < SXCD_NULL_PAGE_LIMIT {
                return CrashFaultKind::NullPointerDeref;
            }
            if (regs.error_code & SXCD_PF_ERR_PRESENT != 0)
                && (regs.error_code & SXCD_PF_ERR_WRITE != 0)
            {
                return CrashFaultKind::WriteToReadOnly;
            }
            CrashFaultKind::UnknownFault {
                vector,
                error_code: regs.error_code,
            }
        }
        _ => CrashFaultKind::UnknownFault {
            vector,
            error_code: regs.error_code,
        },
    }
}

fn parse_and_sanitize_sxcd(data: &[u8]) -> Result<CrashInspectorView, SpindleUiError> {
    if data.len() < SXCD_HEADER_FIXED_LEN + 4 {
        return Err(SpindleUiError::CrashDumpInvalid("unexpected_eof"));
    }

    let payload_len = data.len() - 4;
    let expected_crc = u32::from_le_bytes([
        data[payload_len],
        data[payload_len + 1],
        data[payload_len + 2],
        data[payload_len + 3],
    ]);
    let payload = &data[..payload_len];

    let mut cur = BinCursor::new(payload);
    let magic = cur.read_array::<4>()?;
    if magic != SXCD_MAGIC {
        return Err(SpindleUiError::CrashDumpInvalid("invalid_magic"));
    }
    let version = cur.read_u16()?;
    if version != SXCD_VERSION {
        return Err(SpindleUiError::CrashDumpInvalid("unsupported_version"));
    }
    let actual_crc = crc32_ieee(payload);
    if actual_crc != expected_crc {
        return Err(SpindleUiError::CrashDumpInvalid("checksum_mismatch"));
    }

    let flags = cur.read_u16()?;
    if flags & !SXCD_FLAG_IS_KERNEL != 0 {
        return Err(SpindleUiError::CrashDumpInvalid("unknown_flags"));
    }
    let is_kernel = (flags & SXCD_FLAG_IS_KERNEL) != 0;
    let vector = cur.read_u8()?;
    let reserved = cur.read_array::<3>()?;
    if reserved != [0u8; 3] {
        return Err(SpindleUiError::CrashDumpInvalid("nonzero_reserved"));
    }

    let pid = cur.read_u32()?;
    let pd_id = cur.read_u32()?;
    let timestamp_ns = cur.read_u64()?;
    let stack_guard_low = cur.read_u64()?;
    let stack_guard_high = cur.read_u64()?;

    let registers = CrashRegisterFrame {
        rip: cur.read_u64()?,
        rsp: cur.read_u64()?,
        rbp: cur.read_u64()?,
        cr2: cur.read_u64()?,
        error_code: cur.read_u64()?,
        pkru: cur.read_u32()?,
        rflags: cur.read_u64()?,
    };

    let raw_organ = cur.read_str(SXCD_MAX_ORGAN_NAME_LEN)?;
    let raw_note = cur.read_str(SXCD_MAX_DIAGNOSTIC_NOTE_LEN)?;

    let frame_count = cur.read_u16()? as usize;
    if frame_count > SXCD_MAX_FRAMES {
        return Err(SpindleUiError::CrashDumpInvalid("frames_limit_exceeded"));
    }
    let mut frames = Vec::with_capacity(frame_count);
    for idx in 0..frame_count {
        let ip = cur.read_u64()?;
        let bp = cur.read_u64()?;
        let sp = cur.read_u64()?;
        let module_name = cur.read_opt_str(SXCD_MAX_SYMBOL_NAME_LEN)?;
        let symbol_name = cur.read_opt_str(SXCD_MAX_SYMBOL_NAME_LEN)?;
        let symbol_offset = cur.read_u64()?;
        frames.push(CrashFrameView {
            index: idx,
            ip,
            bp,
            sp,
            module_name,
            symbol_name,
            symbol_offset,
        });
    }

    let symbol_count = cur.read_u16()? as usize;
    if symbol_count > SXCD_MAX_SYMBOLS {
        return Err(SpindleUiError::CrashDumpInvalid("symbols_limit_exceeded"));
    }
    let mut symbols = Vec::with_capacity(symbol_count);
    for _ in 0..symbol_count {
        let module_name = cur.read_str(SXCD_MAX_SYMBOL_NAME_LEN)?;
        let symbol_name = cur.read_str(SXCD_MAX_SYMBOL_NAME_LEN)?;
        let base_addr = cur.read_u64()?;
        let size = cur.read_u64()?;
        symbols.push(ParsedSymbol {
            module_name,
            symbol_name,
            base_addr,
            size,
        });
    }

    let raw_stack_len = cur.read_u32()? as usize;
    if raw_stack_len > SXCD_MAX_RAW_STACK_BYTES {
        return Err(SpindleUiError::CrashDumpInvalid("raw_stack_limit_exceeded"));
    }
    let _raw_stack_discarded = cur.read_bytes(raw_stack_len)?;
    if cur.remaining() != 0 {
        return Err(SpindleUiError::CrashDumpInvalid("trailing_bytes"));
    }

    // Symbolize unresolved frames and sanitize all textual fields.
    let mut redactions_applied = 0usize;
    let (organ_name, n_organ) = sanitize_sensitive_text(&raw_organ);
    redactions_applied += n_organ;
    let (sanitized_note, n_note) = sanitize_sensitive_text(&raw_note);
    redactions_applied += n_note;

    for frame in &mut frames {
        if frame.symbol_name.is_none() {
            let mut best: Option<(&ParsedSymbol, u64)> = None;
            for sym in &symbols {
                if sym.size > 0
                    && frame.ip >= sym.base_addr
                    && frame.ip < sym.base_addr.saturating_add(sym.size)
                {
                    let off = frame.ip - sym.base_addr;
                    if best.is_none_or(|(_, prev_off)| off < prev_off) {
                        best = Some((sym, off));
                    }
                }
            }
            if let Some((sym, off)) = best {
                frame.module_name = Some(sym.module_name.clone());
                frame.symbol_name = Some(sym.symbol_name.clone());
                frame.symbol_offset = off;
            }
        }
        if let Some(ref m) = frame.module_name {
            let (clean, n) = sanitize_sensitive_text(m);
            frame.module_name = Some(clean);
            redactions_applied += n;
        }
        if let Some(ref s) = frame.symbol_name {
            let (clean, n) = sanitize_sensitive_text(s);
            frame.symbol_name = Some(clean);
            redactions_applied += n;
        }
    }

    let fault = classify_sxcd_fault(vector, &registers, stack_guard_low, stack_guard_high);

    Ok(CrashInspectorView {
        loaded: true,
        pid,
        pd_id,
        organ_name,
        is_kernel,
        timestamp_ns,
        fault: Some(fault),
        registers,
        backtrace: frames,
        sanitized_note,
        raw_stack_bytes_stripped: raw_stack_len,
        redactions_applied,
        exported_report: None,
    })
}

fn format_sanitized_crash_report(view: &CrashInspectorView) -> String {
    let mut out = String::new();
    let domain = if view.is_kernel { "kernel" } else { "userspace" };
    let fault_str = view
        .fault
        .as_ref()
        .map(CrashFaultKind::as_str)
        .unwrap_or("UnknownFault");
    let _ = writeln!(
        out,
        "SexOS Spindle Crash Report [{}] organ={} pid={} pd={}",
        domain, view.organ_name, view.pid, view.pd_id
    );
    let _ = writeln!(out, "Fault: {}", fault_str);
    let _ = writeln!(
        out,
        "Regs: RIP={:#018x} RSP={:#018x} RBP={:#018x} CR2={:#018x} ERR={:#x} PKRU={:#010x} RFLAGS={:#x}",
        view.registers.rip,
        view.registers.rsp,
        view.registers.rbp,
        view.registers.cr2,
        view.registers.error_code,
        view.registers.pkru,
        view.registers.rflags
    );
    if !view.sanitized_note.is_empty() {
        let _ = writeln!(out, "Note: {}", view.sanitized_note);
    }
    let _ = writeln!(out, "Backtrace ({} frames):", view.backtrace.len());
    for frame in &view.backtrace {
        match (&frame.module_name, &frame.symbol_name) {
            (Some(m), Some(s)) => {
                let _ = writeln!(
                    out,
                    "  #{:02} {:#018x} {}!{}+{:#x}",
                    frame.index, frame.ip, m, s, frame.symbol_offset
                );
            }
            (None, Some(s)) => {
                let _ = writeln!(
                    out,
                    "  #{:02} {:#018x} {}+{:#x}",
                    frame.index, frame.ip, s, frame.symbol_offset
                );
            }
            _ => {
                let _ = writeln!(out, "  #{:02} {:#018x} <unknown>", frame.index, frame.ip);
            }
        }
    }
    let _ = writeln!(
        out,
        "Privacy: stripped {} raw stack bytes, {} text redactions",
        view.raw_stack_bytes_stripped, view.redactions_applied
    );
    out
}

fn sanitize_sensitive_text(input: &str) -> (String, usize) {
    let (s1, c1) = redact_home_paths(input);
    let (s2, c2) = redact_auth_schemes(&s1);
    let (s3, c3) = redact_kv_secrets(&s2);
    (s3, c1 + c2 + c3)
}

fn redact_home_paths(input: &str) -> (String, usize) {
    const PREFIXES: [&str; 2] = ["/home/", "/Users/"];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched: Option<&str> = None;
        for prefix in PREFIXES {
            if input[i..].starts_with(prefix) {
                matched = Some(prefix);
                break;
            }
        }
        if let Some(prefix) = matched {
            out.push_str(prefix);
            i += prefix.len();
            let start = i;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')'
                )
            {
                i += 1;
            }
            let seg = &input[start..i];
            if seg.is_empty() || seg == "<REDACTED>" {
                out.push_str(seg);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

fn redact_auth_schemes(input: &str) -> (String, usize) {
    const SCHEMES: [&str; 2] = ["bearer ", "basic "];
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched_len: Option<usize> = None;
        for scheme in SCHEMES {
            if lower[i..].starts_with(scheme) {
                let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if boundary {
                    matched_len = Some(scheme.len());
                    break;
                }
            }
        }
        if let Some(slen) = matched_len {
            out.push_str(&input[i..i + slen]);
            i += slen;
            let start = i;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')'
                )
            {
                i += 1;
            }
            let val = &input[start..i];
            if val.is_empty() || val == "<REDACTED>" {
                out.push_str(val);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

fn redact_kv_secrets(input: &str) -> (String, usize) {
    const KEYS: [&str; 4] = ["token=", "secret=", "api_key=", "password="];
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched_len: Option<usize> = None;
        for key in KEYS {
            if lower[i..].starts_with(key) {
                let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if boundary {
                    matched_len = Some(key.len());
                    break;
                }
            }
        }
        if let Some(klen) = matched_len {
            out.push_str(&input[i..i + klen]);
            i += klen;
            let start = i;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b'&'
                )
            {
                i += 1;
            }
            let val = &input[start..i];
            if val.is_empty() || val == "<REDACTED>" {
                out.push_str(val);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

// ── Unit Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn build_test_sxcd_v1(
        is_kernel: bool,
        vector: u8,
        regs: CrashRegisterFrame,
        organ_name: &str,
        diagnostic_note: &str,
        raw_stack_bytes: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&SXCD_MAGIC);
        out.extend_from_slice(&SXCD_VERSION.to_le_bytes());
        let flags: u16 = if is_kernel { SXCD_FLAG_IS_KERNEL } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
        out.push(vector);
        out.extend_from_slice(&[0u8; 3]);
        out.extend_from_slice(&42u32.to_le_bytes()); // pid
        out.extend_from_slice(&7u32.to_le_bytes()); // pd_id
        out.extend_from_slice(&1_234_567_890u64.to_le_bytes()); // timestamp_ns
        out.extend_from_slice(&0x7FFF_0000_0000u64.to_le_bytes()); // stack_guard_low
        out.extend_from_slice(&0x7FFF_0000_4000u64.to_le_bytes()); // stack_guard_high

        out.extend_from_slice(&regs.rip.to_le_bytes());
        out.extend_from_slice(&regs.rsp.to_le_bytes());
        out.extend_from_slice(&regs.rbp.to_le_bytes());
        out.extend_from_slice(&regs.cr2.to_le_bytes());
        out.extend_from_slice(&regs.error_code.to_le_bytes());
        out.extend_from_slice(&regs.pkru.to_le_bytes());
        out.extend_from_slice(&regs.rflags.to_le_bytes());

        // organ_name
        out.extend_from_slice(&(organ_name.len() as u16).to_le_bytes());
        out.extend_from_slice(organ_name.as_bytes());
        // diagnostic_note
        out.extend_from_slice(&(diagnostic_note.len() as u16).to_le_bytes());
        out.extend_from_slice(diagnostic_note.as_bytes());

        // 1 unsymbolized frame
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&regs.rip.to_le_bytes());
        out.extend_from_slice(&regs.rbp.to_le_bytes());
        out.extend_from_slice(&regs.rsp.to_le_bytes());
        out.push(0); // module_name = None
        out.push(0); // symbol_name = None
        out.extend_from_slice(&0u64.to_le_bytes());

        // 1 symbol matching regs.rip
        out.extend_from_slice(&1u16.to_le_bytes());
        let mod_name = "kaleidoscope";
        let sym_name = "render_frame";
        out.extend_from_slice(&(mod_name.len() as u16).to_le_bytes());
        out.extend_from_slice(mod_name.as_bytes());
        out.extend_from_slice(&(sym_name.len() as u16).to_le_bytes());
        out.extend_from_slice(sym_name.as_bytes());
        out.extend_from_slice(&regs.rip.saturating_sub(0x20).to_le_bytes());
        out.extend_from_slice(&0x100u64.to_le_bytes());

        // raw_stack_bytes
        out.extend_from_slice(&(raw_stack_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(raw_stack_bytes);

        let crc = crc32_ieee(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    #[test]
    fn test_split_pane_mode_switching_and_layout_clamping() {
        let mut ui = SpindleUiController::new(120, 40);
        assert_eq!(ui.focused_mode(), PaneMode::Terminal);

        // Horizontal split with out-of-range ratio clamps to [20, 80].
        ui.dispatch(SpindleAction::SetHorizontalSplit {
            primary: PaneMode::Terminal,
            secondary: PaneMode::GdbDebugger,
            split_ratio_pct: 95,
        })
        .unwrap();
        let snap = ui.snapshot();
        assert_eq!(
            snap.layout,
            SplitLayout::Horizontal {
                primary: PaneMode::Terminal,
                secondary: PaneMode::GdbDebugger,
                split_ratio_pct: 80,
            }
        );
        assert!(snap.primary_header.contains("ACTIVE"));
        assert!(snap.secondary_header.as_deref().unwrap().contains("IDLE"));

        // Toggle focus and swap panes.
        ui.dispatch(SpindleAction::ToggleFocus).unwrap();
        assert_eq!(ui.focused_mode(), PaneMode::GdbDebugger);
        ui.dispatch(SpindleAction::SwapPanes).unwrap();
        assert_eq!(ui.focused_mode(), PaneMode::Terminal);

        // Switch secondary to CrashInspector and then collapse.
        ui.dispatch(SpindleAction::SetSecondaryMode(PaneMode::CrashInspector))
            .unwrap();
        assert_eq!(ui.focused_mode(), PaneMode::CrashInspector);
        ui.dispatch(SpindleAction::CollapseToSingle(PaneMode::Terminal))
            .unwrap();
        let final_snap = ui.snapshot();
        assert_eq!(
            final_snap.layout,
            SplitLayout::Single {
                primary: PaneMode::Terminal
            }
        );
        assert_eq!(final_snap.secondary_header, None);
        assert_eq!(final_snap.focus, PaneFocus::Primary);
    }

    #[test]
    fn test_kitty_placement_bounds_and_memory_eviction() {
        // 8 KiB Kitty memory cap.
        let mut ui = SpindleUiController::with_kitty_memory_cap(80, 24, 8192);

        // Oversized single placement rejected cleanly.
        let err = ui
            .dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
                image_id: 99,
                placement_id: 1,
                anchor_line: 0,
                grid_col: 0,
                width_cols: 20,
                height_rows: 10,
                pixel_width: 160,
                pixel_height: 80,
                byte_size: 9000,
                z_index: 0,
                format: KittyImageFormat::Rgba32,
            }))
            .unwrap_err();
        assert_eq!(
            err,
            SpindleUiError::KittyMemoryLimitExceeded {
                requested: 9000,
                cap: 8192
            }
        );

        // Zero-dimension placement rejected.
        let geom_err = ui
            .dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
                image_id: 100,
                placement_id: 1,
                anchor_line: 0,
                grid_col: 0,
                width_cols: 0,
                height_rows: 4,
                pixel_width: 64,
                pixel_height: 64,
                byte_size: 1024,
                z_index: 0,
                format: KittyImageFormat::Png,
            }))
            .unwrap_err();
        assert_eq!(geom_err, SpindleUiError::InvalidKittyGeometry);

        // Add two 4096-byte placements -> fills cap exactly (8192 B).
        for id in 1..=2 {
            ui.dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
                image_id: id,
                placement_id: 1,
                anchor_line: id * 4,
                grid_col: 2,
                width_cols: 16,
                height_rows: 4,
                pixel_width: 128,
                pixel_height: 32,
                byte_size: 4096,
                z_index: 0,
                format: KittyImageFormat::Rgba32,
            }))
            .unwrap();
        }
        assert_eq!(ui.snapshot().kitty_memory_used_bytes, 8192);

        // Adding a 3rd 4096-byte placement must FIFO-evict image #1.
        let outcome = ui
            .dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
                image_id: 3,
                placement_id: 1,
                anchor_line: 12,
                grid_col: 2,
                width_cols: 16,
                height_rows: 4,
                pixel_width: 128,
                pixel_height: 32,
                byte_size: 4096,
                z_index: 0,
                format: KittyImageFormat::Png,
            }))
            .unwrap();
        assert_eq!(
            outcome,
            SpindleDispatchOutcome::KittyEvicted {
                evicted_count: 1,
                evicted_bytes: 4096
            }
        );
        let snap = ui.snapshot();
        assert_eq!(snap.kitty_memory_used_bytes, 8192);
        assert_eq!(snap.kitty_evictions_total, 1);
        assert_eq!(snap.kitty_placements.len(), 2);
        assert_eq!(snap.kitty_placements[0].image_id, 2);
        assert_eq!(snap.kitty_placements[1].image_id, 3);
    }

    #[test]
    fn test_kitty_viewport_scroll_clipping() {
        // Viewport 40x12 -> usable terminal rows = 10.
        let mut ui = SpindleUiController::new(40, 12);
        for i in 0..30 {
            ui.dispatch(SpindleAction::AppendTerminalLine(format!("line {}", i)))
                .unwrap();
        }
        // At scroll_offset = 0, visible lines are [20..30).
        // Anchor a 6-row image at line 18 (top 2 rows clipped above line 20) and col 35 width 10 (5 cols clipped right).
        ui.dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
            image_id: 7,
            placement_id: 1,
            anchor_line: 18,
            grid_col: 35,
            width_cols: 10,
            height_rows: 6,
            pixel_width: 80,
            pixel_height: 48,
            byte_size: 2048,
            z_index: 1,
            format: KittyImageFormat::Rgb24,
        }))
        .unwrap();

        let snap = ui.snapshot();
        let view = &snap.kitty_placements[0];
        assert!(view.visible);
        assert_eq!(view.viewport_row, -2);
        assert_eq!(view.clipped_top_rows, 2);
        assert_eq!(view.clipped_bottom_rows, 0);
        assert_eq!(view.clipped_right_cols, 5);

        // Scroll up by 15 lines -> visible lines are [5..15), so image at [18..24) is fully below viewport.
        ui.dispatch(SpindleAction::ScrollTerminal(15)).unwrap();
        let scrolled = ui.snapshot();
        let view_hidden = &scrolled.kitty_placements[0];
        assert!(!view_hidden.visible);
        assert_eq!(view_hidden.clipped_bottom_rows, 6);
    }

    #[test]
    fn test_osc8_hyperlink_safety_rejects_javascript_and_unsafe_schemes() {
        let mut ui = SpindleUiController::new(100, 30);
        ui.dispatch(SpindleAction::SetCollarLinkGrant(true))
            .unwrap();

        let unsafe_uris = [
            "javascript:alert(1)",
            "JAVASCRIPT:fetch('https://evil.test')",
            "vbscript:msgbox(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "https://example.com/\x07bell",
        ];

        for (i, uri) in unsafe_uris.iter().enumerate() {
            ui.dispatch(SpindleAction::RegisterOsc8Link {
                uri: uri.to_string(),
                label: format!("bad-{}", i),
                anchor_line: i as u32,
                col_start: 0,
                col_end: 8,
            })
            .unwrap();
            ui.dispatch(SpindleAction::FocusLinkById((i + 1) as u32))
                .unwrap();
            let outcome = ui.dispatch(SpindleAction::OpenFocusedLink).unwrap();
            match outcome {
                SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Denied { .. }) => {}
                other => panic!("expected unsafe URI {} to be denied, got {:?}", uri, other),
            }
        }
    }

    #[test]
    fn test_osc8_hyperlink_focus_and_collar_gate() {
        let mut ui = SpindleUiController::new(100, 30);
        ui.dispatch(SpindleAction::RegisterOsc8Link {
            uri: String::from("https://sexos.example/docs"),
            label: String::from("SexOS Docs"),
            anchor_line: 1,
            col_start: 0,
            col_end: 10,
        })
        .unwrap();
        ui.dispatch(SpindleAction::RegisterOsc8Link {
            uri: String::from("quil://apps/spindle/src/main.rs:42"),
            label: String::from("main.rs:42"),
            anchor_line: 2,
            col_start: 0,
            col_end: 10,
        })
        .unwrap();

        // Collar grant starts false -> safe URI must still be denied by Collar.
        let denied = ui.dispatch(SpindleAction::OpenFocusedLink).unwrap();
        assert_eq!(
            denied,
            SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Denied {
                uri: String::from("https://sexos.example/docs"),
                reason: LinkRejectReason::CollarGrantDenied,
            })
        );

        // Grant Collar permission -> opens in Kaleidoscope, then next link opens in Quil.
        ui.dispatch(SpindleAction::SetCollarLinkGrant(true))
            .unwrap();
        let ok_web = ui.dispatch(SpindleAction::OpenFocusedLink).unwrap();
        assert_eq!(
            ok_web,
            SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Allowed {
                uri: String::from("https://sexos.example/docs"),
                target_organ: "Kaleidoscope",
                collar_capability: "collar.kaleidoscope.open_uri",
            })
        );

        ui.dispatch(SpindleAction::FocusNextLink).unwrap();
        let ok_quil = ui.dispatch(SpindleAction::OpenFocusedLink).unwrap();
        assert_eq!(
            ok_quil,
            SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Allowed {
                uri: String::from("quil://apps/spindle/src/main.rs:42"),
                target_organ: "Quil",
                collar_capability: "collar.quil.open_source",
            })
        );
    }

    #[test]
    fn test_gdb_rsp_breakpoint_lifecycle_and_wire_packets() {
        let mut ui = SpindleUiController::new(120, 36);
        ui.dispatch(SpindleAction::GdbAttach {
            target_organ: String::from("sexfiles"),
            initial_pc: 0x401000,
            initial_sp: 0x7FFF_F000,
            initial_bp: 0x7FFF_F040,
        })
        .unwrap();

        let bp_id = match ui
            .dispatch(SpindleAction::GdbAddBreakpoint {
                addr: 0x401040,
                kind: GdbBreakpointKind::Software,
                size: 1,
                source_location: Some(String::from("fs.rs:118")),
            })
            .unwrap()
        {
            SpindleDispatchOutcome::GdbBreakpointCreated(id) => id,
            other => panic!("unexpected outcome: {:?}", other),
        };
        assert_eq!(bp_id, 1);

        // Duplicate breakpoint at same (kind, addr) fails.
        let dup = ui.dispatch(SpindleAction::GdbAddBreakpoint {
            addr: 0x401040,
            kind: GdbBreakpointKind::Software,
            size: 1,
            source_location: None,
        });
        assert_eq!(dup, Err(SpindleUiError::DuplicateBreakpoint));

        // Toggle off and remove -> emits z0 packets.
        ui.dispatch(SpindleAction::GdbToggleBreakpoint(bp_id))
            .unwrap();
        assert!(!ui.snapshot().gdb.breakpoints[0].enabled);

        ui.dispatch(SpindleAction::GdbRemoveBreakpoint(bp_id))
            .unwrap();
        assert!(ui.snapshot().gdb.breakpoints.is_empty());

        let packets = match ui.dispatch(SpindleAction::GdbDrainPendingPackets).unwrap() {
            SpindleDispatchOutcome::GdbPacketsDrained(pkts) => pkts,
            other => panic!("unexpected outcome: {:?}", other),
        };
        assert!(packets.iter().any(|p| p == &encode_rsp_packet("Z0,401040,1")));
        assert!(packets.iter().any(|p| p == &encode_rsp_packet("z0,401040,1")));
    }

    #[test]
    fn test_gdb_rsp_step_register_deltas_and_source_context() {
        let mut ui = SpindleUiController::new(120, 36);
        ui.dispatch(SpindleAction::GdbAttach {
            target_organ: String::from("silk-shell"),
            initial_pc: 0x402000,
            initial_sp: 0x7FFF_E000,
            initial_bp: 0x7FFF_E080,
        })
        .unwrap();

        ui.dispatch(SpindleAction::GdbAddBreakpoint {
            addr: 0x402004,
            kind: GdbBreakpointKind::Software,
            size: 1,
            source_location: Some(String::from("compositor.rs:88")),
        })
        .unwrap();

        ui.dispatch(SpindleAction::GdbLoadSourceContext(vec![
            GdbSourceLine {
                file: String::from("compositor.rs"),
                line: 87,
                addr: 0x402000,
                text: String::from("let damage = surface.damage_rect();"),
                is_current: false,
                has_breakpoint: false,
            },
            GdbSourceLine {
                file: String::from("compositor.rs"),
                line: 88,
                addr: 0x402004,
                text: String::from("surface.commit(damage);"),
                is_current: false,
                has_breakpoint: false,
            },
        ]))
        .unwrap();

        ui.dispatch(SpindleAction::GdbUpdateRegisters(vec![
            (String::from("rax"), 0x10),
            (String::from("rip"), 0x402000),
        ]))
        .unwrap();

        // Single step -> hits breakpoint at 0x402004, rax changes to 0x20.
        ui.dispatch(SpindleAction::GdbStepInstruction).unwrap();
        ui.dispatch(SpindleAction::GdbApplyStopReply {
            signal: 5,
            thread_id: 2,
            pc: 0x402004,
            sp: 0x7FFF_DFF8,
            bp: 0x7FFF_E080,
            reason: String::from("swbreak"),
        })
        .unwrap();
        ui.dispatch(SpindleAction::GdbUpdateRegisters(vec![
            (String::from("rax"), 0x20),
            (String::from("rip"), 0x402004),
            (String::from("rbx"), 0x0),
        ]))
        .unwrap();

        let snap = ui.snapshot();
        assert_eq!(snap.gdb.step_count, 1);
        assert_eq!(snap.gdb.breakpoints[0].hit_count, 1);
        assert!(snap.gdb.registers[0].changed); // rax changed
        assert!(snap.gdb.registers[1].changed); // rip changed
        assert!(!snap.gdb.registers[2].changed); // rbx new (no prior value)
        assert!(!snap.gdb.source_lines[0].is_current);
        assert!(snap.gdb.source_lines[1].is_current);
        assert!(snap.gdb.source_lines[1].has_breakpoint);
    }

    #[test]
    fn test_sxcd_v1_crash_dump_ingestion_and_privacy_sanitized_export() {
        let mut ui = SpindleUiController::new(120, 36);
        let regs = CrashRegisterFrame {
            rip: 0x5555_0120,
            rsp: 0x7FFF_FF00,
            rbp: 0x7FFF_FF40,
            cr2: 0x0000_0018,
            error_code: SXCD_PF_ERR_PK | SXCD_PF_ERR_PRESENT,
            pkru: 0x5555_5550,
            rflags: 0x246,
        };
        let raw_stack = [0xDEu8, 0xAD, 0xBE, 0xEF, 0x11, 0x22, 0x33, 0x44];
        let sxcd = build_test_sxcd_v1(
            false,
            SXCD_VECTOR_PAGE_FAULT,
            regs,
            "kaleidoscope",
            "crash reading /Users/alice/private.txt with Bearer eyJhbGciOiJIUzI1NiJ9.secret token=abc999",
            &raw_stack,
        );

        let loaded = ui.dispatch(SpindleAction::LoadSxcdCrashDump(sxcd)).unwrap();
        assert_eq!(
            loaded,
            SpindleDispatchOutcome::CrashDumpLoaded {
                fault: CrashFaultKind::PkuProtectionKeyViolation,
                raw_stack_bytes_stripped: 8,
                redactions_applied: 3,
            }
        );

        // 1-click load switches focus to CrashInspector.
        assert_eq!(ui.focused_mode(), PaneMode::CrashInspector);

        let exported = match ui
            .dispatch(SpindleAction::ExportSanitizedCrashReport)
            .unwrap()
        {
            SpindleDispatchOutcome::CrashReportExported(r) => r,
            other => panic!("unexpected outcome: {:?}", other),
        };
        assert!(exported.contains("Fault: PkuProtectionKeyViolation"));
        assert!(exported.contains("kaleidoscope!render_frame+0x20"));
        assert!(exported.contains("/Users/<REDACTED>/private.txt"));
        assert!(exported.contains("Bearer <REDACTED>"));
        assert!(exported.contains("token=<REDACTED>"));
        assert!(!exported.contains("alice"));
        assert!(!exported.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!exported.contains("abc999"));
        assert!(exported.contains("stripped 8 raw stack bytes, 3 text redactions"));
    }

    #[test]
    fn test_sxcd_v1_rejects_corrupt_crc_and_bad_magic() {
        let mut ui = SpindleUiController::new(100, 30);
        let regs = CrashRegisterFrame {
            rip: 0x400000,
            rsp: 0x7FFF_F000,
            rbp: 0x7FFF_F020,
            cr2: 0x10,
            error_code: 0,
            pkru: 0,
            rflags: 0x202,
        };
        let mut sxcd = build_test_sxcd_v1(
            false,
            SXCD_VECTOR_PAGE_FAULT,
            regs,
            "spindle",
            "null deref",
            &[1, 2, 3, 4],
        );
        // Flip one byte in the payload -> CRC-32 mismatch.
        sxcd[10] ^= 0xFF;
        assert_eq!(
            ui.dispatch(SpindleAction::LoadSxcdCrashDump(sxcd)),
            Err(SpindleUiError::CrashDumpInvalid("checksum_mismatch"))
        );

        // Bad magic rejected.
        let mut bad_magic = vec![0u8; SXCD_HEADER_FIXED_LEN + 8];
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            ui.dispatch(SpindleAction::LoadSxcdCrashDump(bad_magic)),
            Err(SpindleUiError::CrashDumpInvalid("invalid_magic"))
        );

        // Export before load fails cleanly.
        assert_eq!(
            ui.dispatch(SpindleAction::ExportSanitizedCrashReport),
            Err(SpindleUiError::NoCrashDumpLoaded)
        );
    }

    #[test]
    fn test_canonical_sexos_ui_terminology_audit() {
        // Verify audit catches forbidden terms and accepts canonical SexOS terms.
        assert!(audit_canonical_ui_terms("Spindle Yarn Graft Prune Hotswap Reboot").is_ok());
        assert_eq!(
            audit_canonical_ui_terms("Click to install update"),
            Err("install")
        );
        assert_eq!(
            audit_canonical_ui_terms("Restart required"),
            Err("restart")
        );
        assert_eq!(
            audit_canonical_ui_terms("Inject breakpoint"),
            Err("inject")
        );

        let mut ui = SpindleUiController::new(120, 36);
        ui.dispatch(SpindleAction::SetVerticalSplit {
            primary: PaneMode::Terminal,
            secondary: PaneMode::GdbDebugger,
            split_ratio_pct: 55,
        })
        .unwrap();
        ui.dispatch(SpindleAction::GdbAttach {
            target_organ: String::from("kaleidoscope"),
            initial_pc: 0x401000,
            initial_sp: 0x7FFF_F000,
            initial_bp: 0x7FFF_F040,
        })
        .unwrap();
        ui.dispatch(SpindleAction::SetCollarLinkGrant(true))
            .unwrap();

        let snap = ui.snapshot();
        for text in snap.collect_ui_strings() {
            assert!(
                audit_canonical_ui_terms(text).is_ok(),
                "non-canonical UI term found in: {:?}",
                text
            );
        }
        assert!(snap.window_title.contains("Spindle"));
        assert!(snap.toolbar_labels.contains(&"Yarn"));
        assert!(snap.toolbar_labels.contains(&"Graft Breakpoint"));
        assert!(snap.toolbar_labels.contains(&"Prune Breakpoint"));
        assert!(snap.toolbar_labels.contains(&"Collar Grant"));
    }
}
