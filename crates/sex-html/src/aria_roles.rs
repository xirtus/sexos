// SPDX-License-Identifier: GPL-3.0-only
//! WAI-ARIA 1.2 role resolution, landmark classification, and state/property parsing.
//!
//! Maps HTML elements (tag + attributes, optionally with DOM ancestor context) to their
//! implicit WAI-ARIA 1.2 roles, resolves explicit `role="..."` overrides (including
//! space-separated fallback role token lists), classifies landmarks and live roles, and
//! extracts standard ARIA states and properties.

use crate::dom::{Dom, NodeId};
use alloc::string::String;
use alloc::vec::Vec;

/// Concrete WAI-ARIA 1.2 roles plus synthetic tree roles (`RootWebArea`, `StaticText`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AriaRole {
    // Synthetic / root / text
    RootWebArea,
    StaticText,

    // Landmarks
    Banner,
    Complementary,
    ContentInfo,
    Form,
    Main,
    Navigation,
    Region,
    Search,

    // Widgets
    Alert,
    AlertDialog,
    Button,
    Checkbox,
    ComboBox,
    Dialog,
    GridCell,
    Link,
    Log,
    Marquee,
    MenuItem,
    MenuItemCheckbox,
    MenuItemRadio,
    Option,
    ProgressBar,
    Radio,
    ScrollBar,
    SearchBox,
    Slider,
    SpinButton,
    Status,
    Switch,
    Tab,
    TabPanel,
    TextBox,
    Timer,
    Tooltip,
    TreeItem,

    // Composite widgets
    Grid,
    ListBox,
    Menu,
    MenuBar,
    RadioGroup,
    TabList,
    Tree,
    TreeGrid,

    // Document structure
    Application,
    Article,
    Blockquote,
    Caption,
    Cell,
    Code,
    ColumnHeader,
    Definition,
    Deletion,
    Directory,
    Document,
    Emphasis,
    Feed,
    Figure,
    Generic,
    Group,
    Heading,
    Img,
    Insertion,
    List,
    ListItem,
    Math,
    Meter,
    Note,
    Paragraph,
    Presentation,
    None,
    Row,
    RowGroup,
    RowHeader,
    Separator,
    Strong,
    Subscript,
    Superscript,
    Table,
    Term,
    Time,
    Toolbar,
}

impl AriaRole {
    /// Parses a single WAI-ARIA 1.2 concrete role token (case-insensitive ASCII).
    pub fn from_token(token: &str) -> Option<Self> {
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "banner" => Some(Self::Banner),
            "complementary" => Some(Self::Complementary),
            "contentinfo" => Some(Self::ContentInfo),
            "form" => Some(Self::Form),
            "main" => Some(Self::Main),
            "navigation" => Some(Self::Navigation),
            "region" => Some(Self::Region),
            "search" => Some(Self::Search),

            "alert" => Some(Self::Alert),
            "alertdialog" => Some(Self::AlertDialog),
            "button" => Some(Self::Button),
            "checkbox" => Some(Self::Checkbox),
            "combobox" => Some(Self::ComboBox),
            "dialog" => Some(Self::Dialog),
            "gridcell" => Some(Self::GridCell),
            "link" => Some(Self::Link),
            "log" => Some(Self::Log),
            "marquee" => Some(Self::Marquee),
            "menuitem" => Some(Self::MenuItem),
            "menuitemcheckbox" => Some(Self::MenuItemCheckbox),
            "menuitemradio" => Some(Self::MenuItemRadio),
            "option" => Some(Self::Option),
            "progressbar" => Some(Self::ProgressBar),
            "radio" => Some(Self::Radio),
            "scrollbar" => Some(Self::ScrollBar),
            "searchbox" => Some(Self::SearchBox),
            "slider" => Some(Self::Slider),
            "spinbutton" => Some(Self::SpinButton),
            "status" => Some(Self::Status),
            "switch" => Some(Self::Switch),
            "tab" => Some(Self::Tab),
            "tabpanel" => Some(Self::TabPanel),
            "textbox" => Some(Self::TextBox),
            "timer" => Some(Self::Timer),
            "tooltip" => Some(Self::Tooltip),
            "treeitem" => Some(Self::TreeItem),

            "grid" => Some(Self::Grid),
            "listbox" => Some(Self::ListBox),
            "menu" => Some(Self::Menu),
            "menubar" => Some(Self::MenuBar),
            "radiogroup" => Some(Self::RadioGroup),
            "tablist" => Some(Self::TabList),
            "tree" => Some(Self::Tree),
            "treegrid" => Some(Self::TreeGrid),

            "application" => Some(Self::Application),
            "article" => Some(Self::Article),
            "blockquote" => Some(Self::Blockquote),
            "caption" => Some(Self::Caption),
            "cell" => Some(Self::Cell),
            "code" => Some(Self::Code),
            "columnheader" => Some(Self::ColumnHeader),
            "definition" => Some(Self::Definition),
            "deletion" => Some(Self::Deletion),
            "directory" => Some(Self::Directory),
            "document" => Some(Self::Document),
            "emphasis" => Some(Self::Emphasis),
            "feed" => Some(Self::Feed),
            "figure" => Some(Self::Figure),
            "generic" => Some(Self::Generic),
            "group" => Some(Self::Group),
            "heading" => Some(Self::Heading),
            "img" | "image" => Some(Self::Img),
            "insertion" => Some(Self::Insertion),
            "list" => Some(Self::List),
            "listitem" => Some(Self::ListItem),
            "math" => Some(Self::Math),
            "meter" => Some(Self::Meter),
            "note" => Some(Self::Note),
            "paragraph" => Some(Self::Paragraph),
            "presentation" => Some(Self::Presentation),
            "none" => Some(Self::None),
            "row" => Some(Self::Row),
            "rowgroup" => Some(Self::RowGroup),
            "rowheader" => Some(Self::RowHeader),
            "separator" => Some(Self::Separator),
            "strong" => Some(Self::Strong),
            "subscript" => Some(Self::Subscript),
            "superscript" => Some(Self::Superscript),
            "table" => Some(Self::Table),
            "term" => Some(Self::Term),
            "time" => Some(Self::Time),
            "toolbar" => Some(Self::Toolbar),
            _ => None,
        }
    }

    /// Canonical lowercase role name string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RootWebArea => "rootWebArea",
            Self::StaticText => "staticText",

            Self::Banner => "banner",
            Self::Complementary => "complementary",
            Self::ContentInfo => "contentinfo",
            Self::Form => "form",
            Self::Main => "main",
            Self::Navigation => "navigation",
            Self::Region => "region",
            Self::Search => "search",

            Self::Alert => "alert",
            Self::AlertDialog => "alertdialog",
            Self::Button => "button",
            Self::Checkbox => "checkbox",
            Self::ComboBox => "combobox",
            Self::Dialog => "dialog",
            Self::GridCell => "gridcell",
            Self::Link => "link",
            Self::Log => "log",
            Self::Marquee => "marquee",
            Self::MenuItem => "menuitem",
            Self::MenuItemCheckbox => "menuitemcheckbox",
            Self::MenuItemRadio => "menuitemradio",
            Self::Option => "option",
            Self::ProgressBar => "progressbar",
            Self::Radio => "radio",
            Self::ScrollBar => "scrollbar",
            Self::SearchBox => "searchbox",
            Self::Slider => "slider",
            Self::SpinButton => "spinbutton",
            Self::Status => "status",
            Self::Switch => "switch",
            Self::Tab => "tab",
            Self::TabPanel => "tabpanel",
            Self::TextBox => "textbox",
            Self::Timer => "timer",
            Self::Tooltip => "tooltip",
            Self::TreeItem => "treeitem",

            Self::Grid => "grid",
            Self::ListBox => "listbox",
            Self::Menu => "menu",
            Self::MenuBar => "menubar",
            Self::RadioGroup => "radiogroup",
            Self::TabList => "tablist",
            Self::Tree => "tree",
            Self::TreeGrid => "treegrid",

            Self::Application => "application",
            Self::Article => "article",
            Self::Blockquote => "blockquote",
            Self::Caption => "caption",
            Self::Cell => "cell",
            Self::Code => "code",
            Self::ColumnHeader => "columnheader",
            Self::Definition => "definition",
            Self::Deletion => "deletion",
            Self::Directory => "directory",
            Self::Document => "document",
            Self::Emphasis => "emphasis",
            Self::Feed => "feed",
            Self::Figure => "figure",
            Self::Generic => "generic",
            Self::Group => "group",
            Self::Heading => "heading",
            Self::Img => "img",
            Self::Insertion => "insertion",
            Self::List => "list",
            Self::ListItem => "listitem",
            Self::Math => "math",
            Self::Meter => "meter",
            Self::Note => "note",
            Self::Paragraph => "paragraph",
            Self::Presentation => "presentation",
            Self::None => "none",
            Self::Row => "row",
            Self::RowGroup => "rowgroup",
            Self::RowHeader => "rowheader",
            Self::Separator => "separator",
            Self::Strong => "strong",
            Self::Subscript => "subscript",
            Self::Superscript => "superscript",
            Self::Table => "table",
            Self::Term => "term",
            Self::Time => "time",
            Self::Toolbar => "toolbar",
        }
    }

    /// True if this role is a WAI-ARIA 1.2 landmark role.
    pub const fn is_landmark(self) -> bool {
        matches!(
            self,
            Self::Banner
                | Self::Complementary
                | Self::ContentInfo
                | Self::Form
                | Self::Main
                | Self::Navigation
                | Self::Region
                | Self::Search
        )
    }

    /// True if this role is a presentational / ignored role (`none` or `presentation`).
    pub const fn is_presentational(self) -> bool {
        matches!(self, Self::None | Self::Presentation)
    }

    /// True if this role is an interactive widget role.
    pub const fn is_widget(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::Checkbox
                | Self::ComboBox
                | Self::GridCell
                | Self::Link
                | Self::MenuItem
                | Self::MenuItemCheckbox
                | Self::MenuItemRadio
                | Self::Option
                | Self::ProgressBar
                | Self::Radio
                | Self::ScrollBar
                | Self::SearchBox
                | Self::Slider
                | Self::SpinButton
                | Self::Switch
                | Self::Tab
                | Self::TabPanel
                | Self::TextBox
                | Self::TreeItem
                | Self::ListBox
                | Self::Menu
                | Self::MenuBar
                | Self::RadioGroup
                | Self::TabList
                | Self::Tree
                | Self::TreeGrid
        )
    }

    /// Implicit `aria-live` politeness for live-region roles per WAI-ARIA 1.2.
    pub const fn implicit_live(self) -> AriaLive {
        match self {
            Self::Alert => AriaLive::Assertive,
            Self::Status | Self::Log => AriaLive::Polite,
            _ => AriaLive::Off,
        }
    }

    /// Whether AccName 1.2 allows this role to derive its accessible name from
    /// descendant text content.
    pub const fn supports_name_from_content(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::Cell
                | Self::Checkbox
                | Self::ColumnHeader
                | Self::GridCell
                | Self::Heading
                | Self::Link
                | Self::MenuItem
                | Self::MenuItemCheckbox
                | Self::MenuItemRadio
                | Self::Option
                | Self::Radio
                | Self::Row
                | Self::RowHeader
                | Self::Switch
                | Self::Tab
                | Self::Tooltip
                | Self::TreeItem
                | Self::Caption
                | Self::Legend
        )
    }

    // Internal alias helper not exposed as a distinct enum variant.
    #[allow(non_upper_case_globals)]
    const Legend: Self = Self::Group;
}

/// Tri-state value used by `aria-checked` and `aria-pressed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriState {
    False,
    True,
    Mixed,
}

impl TriState {
    /// Parses `"true"`, `"false"`, or `"mixed"` (ASCII case-insensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "true" => Some(Self::True),
            "false" => Some(Self::False),
            "mixed" => Some(Self::Mixed),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::False => "false",
            Self::True => "true",
            Self::Mixed => "mixed",
        }
    }
}

/// Live-region politeness setting (`aria-live`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AriaLive {
    #[default]
    Off,
    Polite,
    Assertive,
}

impl AriaLive {
    /// Parses `"off"`, `"polite"`, or `"assertive"` (ASCII case-insensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "polite" => Some(Self::Polite),
            "assertive" => Some(Self::Assertive),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Polite => "polite",
            Self::Assertive => "assertive",
        }
    }

    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Parsed WAI-ARIA 1.2 states and properties for an element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AriaProps {
    pub label: Option<String>,
    pub labelledby: Vec<String>,
    pub describedby: Vec<String>,
    pub hidden: Option<bool>,
    pub expanded: Option<bool>,
    pub checked: Option<TriState>,
    pub pressed: Option<TriState>,
    pub selected: Option<bool>,
    pub disabled: bool,
    pub required: bool,
    pub invalid: bool,
    pub modal: bool,
    pub live: AriaLive,
    pub atomic: bool,
    pub level: Option<u8>,
    pub valuenow: Option<f64>,
    pub valuemin: Option<f64>,
    pub valuemax: Option<f64>,
    pub valuetext: Option<String>,
    pub current: Option<String>,
}

/// Looks up an attribute value in a slice of `(name, value)` pairs (case-insensitive name).
fn find_attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn has_attr(attrs: &[(String, String)], name: &str) -> bool {
    find_attr(attrs, name).is_some()
}

fn parse_bool_attr(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_idrefs(value: &str) -> Vec<String> {
    value
        .split_ascii_whitespace()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Resolves the first recognized WAI-ARIA 1.2 role from an explicit `role="..."`
/// attribute value (which may list space-separated fallback roles).
pub fn parse_explicit_role(role_attr: &str) -> Option<AriaRole> {
    for token in role_attr.split_ascii_whitespace() {
        if let Some(role) = AriaRole::from_token(token) {
            return Some(role);
        }
    }
    None
}

/// Implicit HTML heading level (`h1`..`h6` -> `Some(1..=6)`).
pub fn implicit_heading_level(tag: &str) -> Option<u8> {
    match tag.to_ascii_lowercase().as_str() {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

/// Computes the WAI-ARIA 1.2 implicit role for an HTML tag and its attributes,
/// without ancestor context.
pub fn implicit_role(tag: &str, attrs: &[(String, String)]) -> AriaRole {
    let lower = tag.to_ascii_lowercase();
    match lower.as_str() {
        // Non-rendered metadata tags
        "head" | "meta" | "link" | "style" | "script" | "title" | "base" | "template"
        | "noscript" | "param" | "source" | "track" | "col" | "colgroup" => AriaRole::None,

        // Document root
        "html" => AriaRole::Document,

        // Landmarks
        "nav" => AriaRole::Navigation,
        "main" => AriaRole::Main,
        "header" => AriaRole::Banner,
        "footer" => AriaRole::ContentInfo,
        "aside" => AriaRole::Complementary,
        "search" => AriaRole::Search,
        "form" => {
            if has_accessible_name_attr(attrs) {
                AriaRole::Form
            } else {
                AriaRole::Generic
            }
        }
        "section" => {
            if has_accessible_name_attr(attrs) {
                AriaRole::Region
            } else {
                AriaRole::Generic
            }
        }

        // Headings
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => AriaRole::Heading,

        // Interactive elements
        "button" | "summary" => AriaRole::Button,
        "a" | "area" => {
            if has_attr(attrs, "href") {
                AriaRole::Link
            } else {
                AriaRole::Generic
            }
        }
        "input" => implicit_input_role(attrs),
        "textarea" => AriaRole::TextBox,
        "select" => {
            let multiple = has_attr(attrs, "multiple");
            let size_gt_1 = find_attr(attrs, "size")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map_or(false, |n| n > 1);
            if multiple || size_gt_1 {
                AriaRole::ListBox
            } else {
                AriaRole::ComboBox
            }
        }
        "option" => AriaRole::Option,
        "optgroup" | "fieldset" | "details" | "address" => AriaRole::Group,
        "dialog" => AriaRole::Dialog,
        "progress" => AriaRole::ProgressBar,
        "meter" => AriaRole::Meter,
        "output" => AriaRole::Status,

        // Images & graphics
        "img" => {
            // HTML-AAM: <img alt=""> without naming attributes is decorative (presentation).
            let empty_alt = find_attr(attrs, "alt").map_or(false, |a| a.is_empty());
            if empty_alt && !has_accessible_name_attr(attrs) {
                AriaRole::Presentation
            } else {
                AriaRole::Img
            }
        }
        "svg" => AriaRole::Img,
        "figure" => AriaRole::Figure,

        // Tables
        "table" => AriaRole::Table,
        "thead" | "tbody" | "tfoot" => AriaRole::RowGroup,
        "tr" => AriaRole::Row,
        "td" => AriaRole::Cell,
        "th" => match find_attr(attrs, "scope")
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("row" | "rowgroup") => AriaRole::RowHeader,
            _ => AriaRole::ColumnHeader,
        },
        "caption" => AriaRole::Caption,

        // Lists
        "ul" | "ol" | "menu" => AriaRole::List,
        "li" => AriaRole::ListItem,
        "dt" => AriaRole::Term,
        "dd" => AriaRole::Definition,

        // Document structure
        "article" => AriaRole::Article,
        "blockquote" => AriaRole::Blockquote,
        "hr" => AriaRole::Separator,
        "p" => AriaRole::Paragraph,
        "code" => AriaRole::Code,
        "strong" => AriaRole::Strong,
        "em" => AriaRole::Emphasis,
        "del" | "s" => AriaRole::Deletion,
        "ins" => AriaRole::Insertion,
        "sub" => AriaRole::Subscript,
        "sup" => AriaRole::Superscript,
        "time" => AriaRole::Time,
        "math" => AriaRole::Math,

        // Generic containers
        _ => AriaRole::Generic,
    }
}

fn has_accessible_name_attr(attrs: &[(String, String)]) -> bool {
    let non_empty = |name: &str| {
        find_attr(attrs, name).map_or(false, |v| !v.trim().is_empty())
    };
    non_empty("aria-label") || non_empty("aria-labelledby") || non_empty("title")
}

fn implicit_input_role(attrs: &[(String, String)]) -> AriaRole {
    let input_type = find_attr(attrs, "type")
        .map(|t| t.trim().to_ascii_lowercase())
        .unwrap_or_else(|| String::from("text"));
    let has_list = has_attr(attrs, "list");
    match input_type.as_str() {
        "button" | "submit" | "reset" | "image" => AriaRole::Button,
        "checkbox" => AriaRole::Checkbox,
        "radio" => AriaRole::Radio,
        "range" => AriaRole::Slider,
        "number" => AriaRole::SpinButton,
        "search" => {
            if has_list {
                AriaRole::ComboBox
            } else {
                AriaRole::SearchBox
            }
        }
        "hidden" => AriaRole::None,
        "text" | "email" | "tel" | "url" => {
            if has_list {
                AriaRole::ComboBox
            } else {
                AriaRole::TextBox
            }
        }
        // password, date, color, file, or unrecognized -> textbox fallback
        _ => AriaRole::TextBox,
    }
}

/// Resolves the effective WAI-ARIA 1.2 role for a tag + attributes, preferring
/// any valid explicit `role="..."` token over the implicit HTML role.
pub fn resolve_role(tag: &str, attrs: &[(String, String)]) -> AriaRole {
    if let Some(explicit) = find_attr(attrs, "role").and_then(parse_explicit_role) {
        return explicit;
    }
    implicit_role(tag, attrs)
}

/// Ancestor tags that scope `<header>` and `<footer>` out of top-level landmarks
/// per HTML-AAM 1.0.
const SECTIONING_ANCESTORS: &[&str] = &["article", "aside", "main", "nav", "section"];

/// Resolves the effective WAI-ARIA 1.2 role for a node inside a [`Dom`], taking
/// ancestor context into account (e.g., `<header>`/`<footer>` inside `<article>`
/// or `<section>` downgrade from `banner`/`contentinfo` to `generic`).
pub fn resolve_role_in_dom(dom: &Dom, id: NodeId) -> AriaRole {
    match &dom.nodes[id].kind {
        crate::dom::Kind::Document => AriaRole::RootWebArea,
        crate::dom::Kind::Text(_) => AriaRole::StaticText,
        crate::dom::Kind::Element { tag, attrs } => {
            if let Some(explicit) = find_attr(attrs, "role").and_then(parse_explicit_role) {
                return explicit;
            }
            let lower = tag.to_ascii_lowercase();
            if lower == "header" || lower == "footer" {
                let mut cur = dom.nodes[id].parent;
                while let Some(p) = cur {
                    if let Some(ptag) = dom.tag(p) {
                        if SECTIONING_ANCESTORS
                            .iter()
                            .any(|&s| ptag.eq_ignore_ascii_case(s))
                        {
                            return AriaRole::Generic;
                        }
                    }
                    cur = dom.nodes[p].parent;
                }
            }
            implicit_role(tag, attrs)
        }
    }
}

/// Parses ARIA states and properties from an element's attributes and resolved role.
pub fn parse_aria_props(tag: &str, attrs: &[(String, String)], role: AriaRole) -> AriaProps {
    let mut props = AriaProps::default();

    if let Some(v) = find_attr(attrs, "aria-label") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            props.label = Some(String::from(trimmed));
        }
    }
    if let Some(v) = find_attr(attrs, "aria-labelledby") {
        props.labelledby = parse_idrefs(v);
    }
    if let Some(v) = find_attr(attrs, "aria-describedby") {
        props.describedby = parse_idrefs(v);
    }
    if let Some(v) = find_attr(attrs, "aria-hidden") {
        props.hidden = parse_bool_attr(v);
    }
    if let Some(v) = find_attr(attrs, "aria-expanded") {
        props.expanded = parse_bool_attr(v);
    }
    if let Some(v) = find_attr(attrs, "aria-checked") {
        props.checked = TriState::parse(v);
    } else if tag.eq_ignore_ascii_case("input") {
        let input_type = find_attr(attrs, "type")
            .map(|t| t.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if input_type == "checkbox" || input_type == "radio" {
            props.checked = Some(if has_attr(attrs, "checked") {
                TriState::True
            } else {
                TriState::False
            });
        }
    }
    if let Some(v) = find_attr(attrs, "aria-pressed") {
        props.pressed = TriState::parse(v);
    }
    if let Some(v) = find_attr(attrs, "aria-selected") {
        props.selected = parse_bool_attr(v);
    } else if tag.eq_ignore_ascii_case("option") && has_attr(attrs, "selected") {
        props.selected = Some(true);
    }

    // Disabled: native `disabled` attribute or `aria-disabled="true"`.
    props.disabled = has_attr(attrs, "disabled")
        || find_attr(attrs, "aria-disabled")
            .and_then(parse_bool_attr)
            .unwrap_or(false);

    // Required: native `required` attribute or `aria-required="true"`.
    props.required = has_attr(attrs, "required")
        || find_attr(attrs, "aria-required")
            .and_then(parse_bool_attr)
            .unwrap_or(false);

    // Invalid: `aria-invalid` is anything non-empty other than `"false"`.
    if let Some(v) = find_attr(attrs, "aria-invalid") {
        let lv = v.trim().to_ascii_lowercase();
        props.invalid = !lv.is_empty() && lv != "false";
    }

    props.modal = find_attr(attrs, "aria-modal")
        .and_then(parse_bool_attr)
        .unwrap_or(false);

    // Live region: explicit `aria-live` overrides role's implicit live politeness.
    props.live = find_attr(attrs, "aria-live")
        .and_then(AriaLive::parse)
        .unwrap_or_else(|| role.implicit_live());

    props.atomic = find_attr(attrs, "aria-atomic")
        .and_then(parse_bool_attr)
        .unwrap_or_else(|| matches!(role, AriaRole::Alert | AriaRole::Status));

    // Heading level: explicit `aria-level` overrides implicit h1..h6 level.
    props.level = find_attr(attrs, "aria-level")
        .and_then(|v| v.trim().parse::<u8>().ok())
        .filter(|&lvl| lvl >= 1)
        .or_else(|| {
            if role == AriaRole::Heading {
                implicit_heading_level(tag)
            } else {
                None
            }
        });

    // Range values: `aria-valuenow/min/max` with native `value`/`min`/`max` fallback on range/meter/progress.
    props.valuenow = find_attr(attrs, "aria-valuenow")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or_else(|| {
            if matches!(
                role,
                AriaRole::Slider | AriaRole::SpinButton | AriaRole::ProgressBar | AriaRole::Meter
            ) {
                find_attr(attrs, "value").and_then(|v| v.trim().parse::<f64>().ok())
            } else {
                None
            }
        });
    props.valuemin = find_attr(attrs, "aria-valuemin")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or_else(|| {
            if matches!(
                role,
                AriaRole::Slider | AriaRole::SpinButton | AriaRole::ProgressBar | AriaRole::Meter
            ) {
                find_attr(attrs, "min").and_then(|v| v.trim().parse::<f64>().ok())
            } else {
                None
            }
        });
    props.valuemax = find_attr(attrs, "aria-valuemax")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or_else(|| {
            if matches!(
                role,
                AriaRole::Slider | AriaRole::SpinButton | AriaRole::ProgressBar | AriaRole::Meter
            ) {
                find_attr(attrs, "max").and_then(|v| v.trim().parse::<f64>().ok())
            } else {
                None
            }
        });
    if let Some(v) = find_attr(attrs, "aria-valuetext") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            props.valuetext = Some(String::from(trimmed));
        }
    }
    if let Some(v) = find_attr(attrs, "aria-current") {
        let trimmed = v.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("false") {
            props.current = Some(String::from(trimmed));
        }
    }

    props
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    fn attrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (String::from(*k), String::from(*v)))
            .collect()
    }

    #[test]
    fn implicit_html_tag_roles() {
        assert_eq!(implicit_role("button", &[]), AriaRole::Button);
        assert_eq!(
            implicit_role("a", &attrs(&[("href", "https://example.com")])),
            AriaRole::Link
        );
        assert_eq!(implicit_role("a", &[]), AriaRole::Generic);
        assert_eq!(implicit_role("nav", &[]), AriaRole::Navigation);
        assert_eq!(implicit_role("main", &[]), AriaRole::Main);
        assert_eq!(implicit_role("header", &[]), AriaRole::Banner);
        assert_eq!(implicit_role("footer", &[]), AriaRole::ContentInfo);
        assert_eq!(implicit_role("aside", &[]), AriaRole::Complementary);
        for h in ["h1", "h2", "h3", "h4", "h5", "h6"] {
            assert_eq!(implicit_role(h, &[]), AriaRole::Heading);
        }
        assert_eq!(implicit_role("table", &[]), AriaRole::Table);
        assert_eq!(implicit_role("ul", &[]), AriaRole::List);
        assert_eq!(implicit_role("ol", &[]), AriaRole::List);
        assert_eq!(implicit_role("li", &[]), AriaRole::ListItem);
        assert_eq!(implicit_role("dialog", &[]), AriaRole::Dialog);
        assert_eq!(
            implicit_role("img", &attrs(&[("alt", "Logo")])),
            AriaRole::Img
        );
        assert_eq!(
            implicit_role("img", &attrs(&[("alt", "")])),
            AriaRole::Presentation
        );
    }

    #[test]
    fn implicit_input_type_roles() {
        assert_eq!(implicit_role("input", &[]), AriaRole::TextBox);
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "checkbox")])),
            AriaRole::Checkbox
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "radio")])),
            AriaRole::Radio
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "submit")])),
            AriaRole::Button
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "range")])),
            AriaRole::Slider
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "number")])),
            AriaRole::SpinButton
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "search")])),
            AriaRole::SearchBox
        );
        assert_eq!(
            implicit_role("input", &attrs(&[("type", "hidden")])),
            AriaRole::None
        );
    }

    #[test]
    fn explicit_role_override_and_fallback_list() {
        assert_eq!(
            resolve_role("div", &attrs(&[("role", "button")])),
            AriaRole::Button
        );
        // Unknown first token falls through to second valid token.
        assert_eq!(
            resolve_role("div", &attrs(&[("role", "unknown-widget switch checkbox")])),
            AriaRole::Switch
        );
        // All unknown tokens fall back to implicit HTML role.
        assert_eq!(
            resolve_role("nav", &attrs(&[("role", "foo bar")])),
            AriaRole::Navigation
        );
    }

    #[test]
    fn landmark_classification_and_scoped_header_footer() {
        assert!(AriaRole::Banner.is_landmark());
        assert!(AriaRole::Navigation.is_landmark());
        assert!(AriaRole::Main.is_landmark());
        assert!(AriaRole::ContentInfo.is_landmark());
        assert!(AriaRole::Complementary.is_landmark());
        assert!(AriaRole::Search.is_landmark());
        assert!(AriaRole::Region.is_landmark());
        assert!(AriaRole::Form.is_landmark());
        assert!(!AriaRole::Button.is_landmark());
        assert!(!AriaRole::Generic.is_landmark());

        let dom = parse(
            "<header id='top'>Top</header><article><header id='inner'>Inner</header><footer id='f'>Foot</footer></article>",
        );
        let top = dom.by_id(Dom::ROOT, "top").unwrap();
        let inner = dom.by_id(Dom::ROOT, "inner").unwrap();
        let foot = dom.by_id(Dom::ROOT, "f").unwrap();
        assert_eq!(resolve_role_in_dom(&dom, top), AriaRole::Banner);
        assert_eq!(resolve_role_in_dom(&dom, inner), AriaRole::Generic);
        assert_eq!(resolve_role_in_dom(&dom, foot), AriaRole::Generic);
    }

    #[test]
    fn parse_aria_states_and_properties() {
        let a = attrs(&[
            ("aria-label", "Volume"),
            ("aria-labelledby", "lbl1 lbl2"),
            ("aria-describedby", "desc1"),
            ("aria-hidden", "false"),
            ("aria-expanded", "true"),
            ("aria-checked", "mixed"),
            ("aria-disabled", "true"),
            ("aria-live", "assertive"),
            ("aria-level", "3"),
            ("aria-valuenow", "42.5"),
            ("aria-valuemin", "0"),
            ("aria-valuemax", "100"),
        ]);
        let props = parse_aria_props("div", &a, AriaRole::Slider);
        assert_eq!(props.label.as_deref(), Some("Volume"));
        assert_eq!(props.labelledby, alloc::vec!["lbl1", "lbl2"]);
        assert_eq!(props.describedby, alloc::vec!["desc1"]);
        assert_eq!(props.hidden, Some(false));
        assert_eq!(props.expanded, Some(true));
        assert_eq!(props.checked, Some(TriState::Mixed));
        assert!(props.disabled);
        assert_eq!(props.live, AriaLive::Assertive);
        assert_eq!(props.level, Some(3));
        assert_eq!(props.valuenow, Some(42.5));
        assert_eq!(props.valuemin, Some(0.0));
        assert_eq!(props.valuemax, Some(100.0));
    }
}
