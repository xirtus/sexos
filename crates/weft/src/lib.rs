// SPDX-License-Identifier: GPL-3.0-only
//! Weft: the SexOS UI toolkit.
//!
//! A window's interface is a [`Ui`]: a tree of retained widgets laid out by taffy
//! (flexbox and grid), painted with tiny-skia shapes and sex-font text into the
//! window's pixels, and described to screen readers as an AccessKit tree. Programs
//! build widgets once, feed [`input::Event`]s to [`Ui::handle`], act on the
//! [`Response`]s that come back, and call [`Ui::paint`] when [`Ui::needs_paint`].
//!
//! Every program gets the same keyboard model (Tab order, arrows, Enter, Escape, F10,
//! Shift+F10, Ctrl+Shift+P), menus, a command palette, dialogs, toasts, tooltips,
//! document tabs, themes (light, dark, high contrast, any accent, any scale) and
//! translations from Fluent files. See `docs/handoff/WEFT_2026_11_14.md`.
#![no_std]
extern crate alloc;

use alloc::string::String;

pub mod a11y;
#[forbid(unsafe_code)]
pub mod arena_layout;
mod build;
#[forbid(unsafe_code)]
pub mod chart_widget;
#[forbid(unsafe_code)]
pub mod coach;
#[forbid(unsafe_code)]
pub mod code_editor;
#[forbid(unsafe_code)]
pub mod command_bar;
#[forbid(unsafe_code)]
pub mod design_tokens;
pub mod dnd;
#[forbid(unsafe_code)]
pub mod dnd_overlay;
mod draw;
pub mod edit;
mod events;
#[forbid(unsafe_code)]
pub mod focus_ring;
pub mod geom;
pub mod i18n;
pub mod icons;
pub mod input;
#[forbid(unsafe_code)]
pub mod layout_cache;
pub mod menu;
#[forbid(unsafe_code)]
pub mod motion_presets;
pub mod nav_chrome;
mod overlays;
pub mod paint;
#[cfg(feature = "sexos")]
pub mod sexos;
pub mod split_view;
#[forbid(unsafe_code)]
pub mod spring_anim;
pub mod text;
pub mod theme;
mod ui;
pub mod virtual_list;
pub mod widget;

pub use arena_layout::{
    AlignItems, ArenaNodeId, EdgeInsets, FlexDirection, JustifyContent, LayoutArena, LayoutNode,
    LayoutStyle, SolveStats,
};
pub use chart_widget::{
    compute_nice_scale, AxisBounds, AxisTick, BarRect, ChartLayout, ChartSeries, ChartWidget,
    Crosshair, DataPoint, HitPoint, LegendItem, LegendLayout, LegendPosition, SeriesGeometry,
    SeriesKind,
};
pub use coach::{Coach, CoachControls, CoachStep};
pub use code_editor::{
    tokenize, BracketKind, BracketMatch, CodeEditorModel, Cursor, GutterMetrics, IndentConfig,
    Language, PieceTable, TokenKind, TokenSpan, DEFAULT_COALESCE_WINDOW_MS,
    DEFAULT_MAX_UNDO_HISTORY,
};
pub use command_bar::{
    CommandBar, CommandBarCategory, CommandBarEntry, CommandBarLayout, CommandBarOutcome,
    CommandBarPayload, CommandBarRow,
};
pub use design_tokens::{
    contrast_ratio, relative_luminance, ColorTokens, ContrastFailure, DesignTokens,
    ElevationTokens, RadiusScale, ShadowSpec, SpacingScale, TypeRamp, TypeStyle,
    WCAG_AA_LARGE_TEXT, WCAG_AA_NORMAL_TEXT, WCAG_AAA_LARGE_TEXT, WCAG_AAA_NORMAL_TEXT,
};
pub use dnd::{
    DragOutcome, DragPayload, DragSession, DragState, DropTarget, QuickOpen, QuickOpenAction,
    QuickOpenItem, QuickOpenKind, QuickOpenMatch, DRAG_THRESHOLD_PX,
};
pub use dnd_overlay::{
    compute_auto_scroll, AutoScrollConfig, AutoScrollDelta, AutoScrollEdges, DndOverlay,
    DndOverlayEvent, DndOverlayState, DropEffect, DropZone, GhostCardLayout, HighlightRing,
    LiquidGlassStyle,
};
pub use motion_presets::{
    substep_240hz, MotionPolicy, SheetEvent, SheetLayout, SheetPresenter, SheetState, SpringSpec,
    ToastAnchor, ToastEvent, ToastEventKind, ToastLifecycle, ToastSlotLayout, ToastStack,
    TransitionPhase, WindowPose, WindowTransition, WindowTransitionKind, FRAME_DT_MS,
    FRAME_DT_SECS, MOTION_HZ,
};
pub use focus_ring::{FocusDirection, FocusNode, FocusRingController, FocusTrapScope};
pub use geom::{Point, Rect};
pub use sex_font::Style as FontStyle;
pub use split_view::{SplitAxis, SplitEvent, SplitLayout, SplitPane, SplitView};
pub use spring_anim::{
    MotionCurve, SpringAnimator, SpringConfig, DEFAULT_POSITION_EPSILON, DEFAULT_VELOCITY_EPSILON,
};
pub use text::Face;
pub use i18n::{Arg, Strings};
pub use input::{Button, Event, Key, Pointer, PointerKind, Shortcut};
pub use layout_cache::{CacheStats, CachedLayout, Constraints, LayoutCache, LayoutKey, NodeId};
pub use menu::{Command, Commands, Menu, MenuItem};
pub use nav_chrome::{
    measure_items, parse_path_segments, place_in_viewport, place_submenu_in_viewport,
    BreadcrumbBar, BreadcrumbClick, BreadcrumbItem, BreadcrumbLayout, BreadcrumbMetrics,
    BreadcrumbSegment, ContextMenu, ContextMenuAction, ContextMenuItem, MenuMetrics,
    MenuPlacement,
};
pub use overlays::{
    CheatsheetLayout, CheatsheetRow, CheatsheetSection, ShortcutBinding, ShortcutCategory,
    ShortcutRegistry, ToastEntry, ToastLevel, ToastQueue,
};
pub use theme::{Color, Density, Mode, Theme, ThemePreset};
pub use ui::{DialogId, NativeMenu, NativeRow, Ui};
pub use virtual_list::{
    CellValue, ColumnType, DataTableModel, HeaderCellRect, SortKey, SortOrder,
    StickyHeaderGeometry, TableColumn, VirtualList, VisibleWindow, DEFAULT_HEADER_HEIGHT,
    DEFAULT_OVERSCAN, MIN_ROW_HEIGHT,
};
pub use widget::{Align, ButtonStyle, Column, Fill, Id, Layout, ListModel, Rows, Selection, Tab, TextStyle};

/// Something the person did that the program may want to act on.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// A button was pressed (click, Space or Enter).
    Clicked(Id),
    /// A check box, switch or radio button changed to this state.
    Toggled(Id, bool),
    /// A field's text or a slider's value changed.
    Changed(Id),
    /// Enter in a field.
    Submitted(Id),
    /// A list's selection changed.
    Selected(Id),
    /// A row was opened: double-click or Enter.
    Activated(Id, usize),
    /// A tree row should open (`true`) or close: change the model, then
    /// [`Ui::model_changed`].
    Expand(Id, usize, bool),
    /// A table's header was clicked: sort by this column (Weft shows the arrow once
    /// the program calls [`Ui::set_sort`]).
    Sort(Id, usize),
    /// Something happened to a tab strip.
    Tab(Id, TabEvent),
    /// A command ran, from a shortcut, a menu, the palette or a toast.
    Command(String),
    /// A dialog was answered.
    Dialog(DialogId, DialogValue),
    /// Text was copied or cut: put it on the system clipboard.
    Copy(String),
    /// The person asked to close the window.
    Close,
}

/// What happened to a tab strip. Weft has already done what it can (switched,
/// reordered, pinned); closing and opening are the program's to do.
#[derive(Clone, Debug, PartialEq)]
pub enum TabEvent {
    /// This tab is now the active one.
    Selected(usize),
    /// The person asked to close this tab: call [`Ui::remove_tab`] when ready.
    Closed(usize),
    /// Close every tab but this one (after asking about unsaved ones).
    CloseOthers(usize),
    /// The New Tab button or Ctrl+T.
    New,
    /// A tab was dragged from one place to another (already moved).
    Moved { from: usize, to: usize },
    /// A tab was pinned or unpinned (already moved to its new place).
    Pinned(usize, bool),
    /// A tab was dragged out of the strip, dropped at this window point: open it in a
    /// new window (and remove it here).
    TornOff(usize, Point),
}

/// A dialog's answer.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogValue {
    /// The index of the button pressed.
    Button(usize),
    /// Escape, or the Cancel button.
    Cancelled,
    /// A prompt's text.
    Text(String),
    /// A colour picker's colour.
    Color(Color),
    /// A font picker's face and size.
    Font { family: String, size: f32 },
}
