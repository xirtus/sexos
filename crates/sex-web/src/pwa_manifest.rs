// SPDX-License-Identifier: GPL-3.0-only
//! W3C Web App Manifest parser, URL/scope resolution, icon DPI selector, and
//! PWA installability evaluator (`#![no_std]` + `alloc`) for Kaleidoscope.
//!
//! Provides:
//! - [`WebAppManifest`]: `#![no_std]` recursive-descent JSON parser for W3C Web
//!   App Manifest members (`name`, `short_name`, `id`, `description`, `start_url`,
//!   `scope`, `display`, `display_override`, `theme_color`, `background_color`,
//!   `icons`, `shortcuts`).
//! - [`resolve_start_url`], [`resolve_scope`], [`is_in_scope`], and
//!   [`select_best_icon`]: URL canonicalization, same-origin scope boundary
//!   enforcement, and DPI-aware icon selection.
//! - [`evaluate_installability`] / [`evaluate_installability_with_registry`]:
//!   Produces an [`InstallabilityReport`] checking secure origin
//!   (HTTPS / localhost), manifest validity, minimum 192px icon requirement,
//!   and service worker readiness.

use alloc::string::String;
use alloc::vec::Vec;

use crate::service_worker::ServiceWorkerRegistry;

/// Minimum square icon dimension (in px) required for PWA installability.
pub const MIN_INSTALLABLE_ICON_PX: u32 = 192;

/// Maximum JSON nesting depth accepted by the manifest parser to prevent stack exhaustion.
const MAX_JSON_DEPTH: usize = 32;

/// Errors returned while parsing a Web App Manifest or resolving manifest URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// The input was not valid JSON or did not contain a top-level JSON object.
    InvalidJson,
    /// JSON nesting exceeded [`MAX_JSON_DEPTH`].
    NestingTooDeep,
    /// A URL required for resolution was empty or malformed.
    InvalidUrl,
    /// `start_url` resolved to a different origin than the document URL.
    CrossOriginStartUrl,
}

/// W3C Web App Manifest `display` member values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayMode {
    /// Opens without any browser UI and occupies the full display area.
    Fullscreen,
    /// Looks and feels like a standalone native application.
    Standalone,
    /// Standalone-like window with minimal navigation controls (back/forward/reload).
    MinimalUi,
    /// Standard browser tab experience.
    #[default]
    Browser,
}

impl DisplayMode {
    /// Parses a W3C `display` string (case-insensitive ASCII).
    pub fn parse(s: &str) -> Option<Self> {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "fullscreen" => Some(Self::Fullscreen),
            "standalone" => Some(Self::Standalone),
            "minimal-ui" => Some(Self::MinimalUi),
            "browser" => Some(Self::Browser),
            _ => None,
        }
    }

    /// Canonical W3C string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fullscreen => "fullscreen",
            Self::Standalone => "standalone",
            Self::MinimalUi => "minimal-ui",
            Self::Browser => "browser",
        }
    }

    /// Returns `true` if this display mode qualifies for standalone/app-mode installation.
    pub const fn is_app_mode(self) -> bool {
        matches!(self, Self::Fullscreen | Self::Standalone | Self::MinimalUi)
    }
}

/// Entries in the W3C `display_override` fallback chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayOverride {
    Fullscreen,
    Standalone,
    MinimalUi,
    Browser,
    /// Desktop PWA Window Controls Overlay (`window-controls-overlay`).
    WindowControlsOverlay,
    /// Tabbed application mode (`tabbed`).
    Tabbed,
    /// Borderless application window (`borderless`).
    Borderless,
}

impl DisplayOverride {
    /// Parses a `display_override` token (case-insensitive ASCII).
    pub fn parse(s: &str) -> Option<Self> {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "fullscreen" => Some(Self::Fullscreen),
            "standalone" => Some(Self::Standalone),
            "minimal-ui" => Some(Self::MinimalUi),
            "browser" => Some(Self::Browser),
            "window-controls-overlay" => Some(Self::WindowControlsOverlay),
            "tabbed" => Some(Self::Tabbed),
            "borderless" => Some(Self::Borderless),
            _ => None,
        }
    }

    /// Maps an override entry to its corresponding base [`DisplayMode`].
    pub const fn to_display_mode(self) -> DisplayMode {
        match self {
            Self::Fullscreen | Self::Borderless => DisplayMode::Fullscreen,
            Self::Standalone | Self::WindowControlsOverlay | Self::Tabbed => {
                DisplayMode::Standalone
            }
            Self::MinimalUi => DisplayMode::MinimalUi,
            Self::Browser => DisplayMode::Browser,
        }
    }
}

/// Icon dimensions parsed from a manifest icon's `sizes` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSize {
    /// Scalable icon (e.g. SVG with `"sizes": "any"`).
    Any,
    /// Fixed raster dimensions in pixels (`width x height`).
    Fixed { width: u32, height: u32 },
}

impl IconSize {
    /// Returns the smaller of `(width, height)` for fixed sizes, or `None` for `Any`.
    pub const fn min_dim(self) -> Option<u32> {
        match self {
            Self::Any => None,
            Self::Fixed { width, height } => {
                if width < height {
                    Some(width)
                } else {
                    Some(height)
                }
            }
        }
    }
}

/// W3C Web App Manifest icon `purpose` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconPurpose {
    Any,
    Maskable,
    Monochrome,
}

impl IconPurpose {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "any" => Some(Self::Any),
            "maskable" => Some(Self::Maskable),
            "monochrome" => Some(Self::Monochrome),
            _ => None,
        }
    }
}

/// An icon entry in `icons` or a shortcut's `icons` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestIcon {
    pub src: String,
    pub sizes: Vec<IconSize>,
    pub mime_type: Option<String>,
    pub purpose: Vec<IconPurpose>,
}

impl ManifestIcon {
    /// Returns `true` if the icon declares the given [`IconPurpose`].
    pub fn has_purpose(&self, purpose: IconPurpose) -> bool {
        if self.purpose.is_empty() {
            return purpose == IconPurpose::Any;
        }
        self.purpose.contains(&purpose)
    }

    /// Returns `true` if the icon is scalable (`any`) or has a fixed dimension `>= min_px`.
    pub fn satisfies_min_size(&self, min_px: u32) -> bool {
        self.sizes.iter().any(|s| match *s {
            IconSize::Any => true,
            IconSize::Fixed { width, height } => width >= min_px && height >= min_px,
        })
    }

    /// Largest square-bounded pixel dimension advertised by this icon (`u32::MAX` for `Any`, `0` if none).
    pub fn max_square_px(&self) -> u32 {
        let mut best = 0u32;
        for s in &self.sizes {
            match *s {
                IconSize::Any => return u32::MAX,
                IconSize::Fixed { width, height } => {
                    let dim = width.min(height);
                    if dim > best {
                        best = dim;
                    }
                }
            }
        }
        best
    }
}

/// A shortcut entry in the W3C `shortcuts` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestShortcut {
    pub name: String,
    pub short_name: Option<String>,
    pub description: Option<String>,
    pub url: String,
    pub icons: Vec<ManifestIcon>,
}

/// Parsed W3C Web App Manifest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebAppManifest {
    pub name: Option<String>,
    pub short_name: Option<String>,
    pub id: Option<String>,
    pub description: Option<String>,
    pub start_url: Option<String>,
    pub scope: Option<String>,
    pub display: DisplayMode,
    pub display_override: Vec<DisplayOverride>,
    pub theme_color: Option<String>,
    pub background_color: Option<String>,
    pub icons: Vec<ManifestIcon>,
    pub shortcuts: Vec<ManifestShortcut>,
}

impl WebAppManifest {
    /// Parses a W3C Web App Manifest from UTF-8 JSON text.
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        let mut parser = JsonParser::new(json);
        let root = parser.parse_value(0)?;
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(ManifestError::InvalidJson);
        }
        let JsonValue::Object(entries) = root else {
            return Err(ManifestError::InvalidJson);
        };

        let mut manifest = Self::default();
        for (key, value) in entries {
            match key.as_str() {
                "name" => manifest.name = json_non_empty_string(value),
                "short_name" => manifest.short_name = json_non_empty_string(value),
                "id" => manifest.id = json_non_empty_string(value),
                "description" => manifest.description = json_non_empty_string(value),
                "start_url" => manifest.start_url = json_non_empty_string(value),
                "scope" => manifest.scope = json_non_empty_string(value),
                "display" => {
                    if let JsonValue::String(s) = value {
                        if let Some(mode) = DisplayMode::parse(&s) {
                            manifest.display = mode;
                        }
                    }
                }
                "display_override" => {
                    if let JsonValue::Array(items) = value {
                        for item in items {
                            if let JsonValue::String(s) = item {
                                if let Some(ov) = DisplayOverride::parse(&s) {
                                    manifest.display_override.push(ov);
                                }
                            }
                        }
                    }
                }
                "theme_color" => manifest.theme_color = json_non_empty_string(value),
                "background_color" => manifest.background_color = json_non_empty_string(value),
                "icons" => {
                    if let JsonValue::Array(items) = value {
                        manifest.icons = parse_icons_array(items);
                    }
                }
                "shortcuts" => {
                    if let JsonValue::Array(items) = value {
                        manifest.shortcuts = parse_shortcuts_array(items);
                    }
                }
                _ => {}
            }
        }
        Ok(manifest)
    }

    /// Preferred full title (`name`, falling back to `short_name`).
    pub fn title(&self) -> Option<&str> {
        self.name.as_deref().or(self.short_name.as_deref())
    }

    /// Preferred compact label (`short_name`, falling back to `name`).
    pub fn label(&self) -> Option<&str> {
        self.short_name.as_deref().or(self.name.as_deref())
    }

    /// Effective [`DisplayMode`] after consulting `display_override` first, then `display`.
    pub fn effective_display(&self) -> DisplayMode {
        if let Some(first) = self.display_override.first() {
            first.to_display_mode()
        } else {
            self.display
        }
    }

    /// Parses `theme_color` as `0xAARRGGBB` if valid CSS hex/rgb/named color.
    pub fn theme_color_argb(&self) -> Option<u32> {
        self.theme_color.as_deref().and_then(parse_css_color)
    }

    /// Parses `background_color` as `0xAARRGGBB` if valid CSS hex/rgb/named color.
    pub fn background_color_argb(&self) -> Option<u32> {
        self.background_color.as_deref().and_then(parse_css_color)
    }

    /// Returns `true` if at least one icon meets or exceeds `min_px` (or is `"any"`).
    pub fn has_icon_at_least(&self, min_px: u32) -> bool {
        self.icons.iter().any(|icon| icon.satisfies_min_size(min_px))
    }
}

fn json_non_empty_string(v: JsonValue) -> Option<String> {
    match v {
        JsonValue::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(String::from(trimmed))
            }
        }
        _ => None,
    }
}

fn parse_icon_sizes(raw: &str) -> Vec<IconSize> {
    let mut out = Vec::new();
    for token in raw.split_ascii_whitespace() {
        if token.eq_ignore_ascii_case("any") {
            out.push(IconSize::Any);
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(x_pos) = lower.find('x') {
            let w_str = &lower[..x_pos];
            let h_str = &lower[x_pos + 1..];
            if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                if w > 0 && h > 0 {
                    out.push(IconSize::Fixed { width: w, height: h });
                }
            }
        }
    }
    out
}

fn parse_icon_purposes(raw: &str) -> Vec<IconPurpose> {
    let mut out = Vec::new();
    for token in raw.split_ascii_whitespace() {
        if let Some(p) = IconPurpose::parse(token) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    if out.is_empty() {
        out.push(IconPurpose::Any);
    }
    out
}

fn parse_icons_array(items: Vec<JsonValue>) -> Vec<ManifestIcon> {
    let mut icons = Vec::new();
    for item in items {
        let JsonValue::Object(fields) = item else {
            continue;
        };
        let mut src = None;
        let mut sizes = Vec::new();
        let mut mime_type = None;
        let mut purpose = Vec::new();
        for (k, v) in fields {
            match k.as_str() {
                "src" => src = json_non_empty_string(v),
                "sizes" => {
                    if let JsonValue::String(s) = v {
                        sizes = parse_icon_sizes(&s);
                    }
                }
                "type" => mime_type = json_non_empty_string(v),
                "purpose" => {
                    if let JsonValue::String(s) = v {
                        purpose = parse_icon_purposes(&s);
                    }
                }
                _ => {}
            }
        }
        if let Some(src) = src {
            if purpose.is_empty() {
                purpose.push(IconPurpose::Any);
            }
            icons.push(ManifestIcon {
                src,
                sizes,
                mime_type,
                purpose,
            });
        }
    }
    icons
}

fn parse_shortcuts_array(items: Vec<JsonValue>) -> Vec<ManifestShortcut> {
    let mut shortcuts = Vec::new();
    for item in items {
        let JsonValue::Object(fields) = item else {
            continue;
        };
        let mut name = None;
        let mut short_name = None;
        let mut description = None;
        let mut url = None;
        let mut icons = Vec::new();
        for (k, v) in fields {
            match k.as_str() {
                "name" => name = json_non_empty_string(v),
                "short_name" => short_name = json_non_empty_string(v),
                "description" => description = json_non_empty_string(v),
                "url" => url = json_non_empty_string(v),
                "icons" => {
                    if let JsonValue::Array(arr) = v {
                        icons = parse_icons_array(arr);
                    }
                }
                _ => {}
            }
        }
        if let (Some(name), Some(url)) = (name, url) {
            shortcuts.push(ManifestShortcut {
                name,
                short_name,
                description,
                url,
                icons,
            });
        }
    }
    shortcuts
}

// ---------------------------------------------------------------------------
// CSS Color Parser (0xAARRGGBB)
// ---------------------------------------------------------------------------

/// Parses a CSS color string (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`,
/// `rgb(r,g,b)`, `rgba(r,g,b,a)`, or common named colors) into `0xAARRGGBB`.
pub fn parse_css_color(input: &str) -> Option<u32> {
    let s = input.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 3 {
            let r = parts[0].parse::<u8>().ok()? as u32;
            let g = parts[1].parse::<u8>().ok()? as u32;
            let b = parts[2].parse::<u8>().ok()? as u32;
            return Some(0xFF00_0000 | (r << 16) | (g << 8) | b);
        }
        return None;
    }
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 4 {
            let r = parts[0].parse::<u8>().ok()? as u32;
            let g = parts[1].parse::<u8>().ok()? as u32;
            let b = parts[2].parse::<u8>().ok()? as u32;
            let a_f = parts[3].parse::<f32>().ok()?;
            if !(0.0..=1.0).contains(&a_f) {
                return None;
            }
            let a = libm::roundf(a_f * 255.0) as u32;
            return Some((a << 24) | (r << 16) | (g << 8) | b);
        }
        return None;
    }
    match lower.as_str() {
        "black" => Some(0xFF00_0000),
        "white" => Some(0xFFFF_FFFF),
        "red" => Some(0xFFFF_0000),
        "green" => Some(0xFF00_8000),
        "blue" => Some(0xFF00_00FF),
        "yellow" => Some(0xFFFF_FF00),
        "cyan" | "aqua" => Some(0xFF00_FFFF),
        "magenta" | "fuchsia" => Some(0xFFFF_00FF),
        "gray" | "grey" => Some(0xFF80_8080),
        "silver" => Some(0xFFC0_C0C0),
        "navy" => Some(0xFF00_0080),
        "teal" => Some(0xFF00_8080),
        "orange" => Some(0xFFFF_A500),
        "purple" => Some(0xFF80_0080),
        "transparent" => Some(0x0000_0000),
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<u32> {
    let bytes = hex.as_bytes();
    let digit = |b: u8| -> Option<u32> {
        match b {
            b'0'..=b'9' => Some((b - b'0') as u32),
            b'a'..=b'f' => Some((b - b'a' + 10) as u32),
            b'A'..=b'F' => Some((b - b'A' + 10) as u32),
            _ => None,
        }
    };
    match bytes.len() {
        3 => {
            let r = digit(bytes[0])? * 17;
            let g = digit(bytes[1])? * 17;
            let b = digit(bytes[2])? * 17;
            Some(0xFF00_0000 | (r << 16) | (g << 8) | b)
        }
        4 => {
            let r = digit(bytes[0])? * 17;
            let g = digit(bytes[1])? * 17;
            let b = digit(bytes[2])? * 17;
            let a = digit(bytes[3])? * 17;
            Some((a << 24) | (r << 16) | (g << 8) | b)
        }
        6 => {
            let r = (digit(bytes[0])? << 4) | digit(bytes[1])?;
            let g = (digit(bytes[2])? << 4) | digit(bytes[3])?;
            let b = (digit(bytes[4])? << 4) | digit(bytes[5])?;
            Some(0xFF00_0000 | (r << 16) | (g << 8) | b)
        }
        8 => {
            let r = (digit(bytes[0])? << 4) | digit(bytes[1])?;
            let g = (digit(bytes[2])? << 4) | digit(bytes[3])?;
            let b = (digit(bytes[4])? << 4) | digit(bytes[5])?;
            let a = (digit(bytes[6])? << 4) | digit(bytes[7])?;
            Some((a << 24) | (r << 16) | (g << 8) | b)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// URL Parsing, Resolution, Scope Matching & Secure Context
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl ParsedUrl {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let scheme_pos = trimmed.find("://")?;
        let scheme = trimmed[..scheme_pos].to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return None;
        }
        let after_scheme = &trimmed[scheme_pos + 3..];
        let (authority, rest) = match after_scheme.find(['/', '?', '#']) {
            Some(i) => (&after_scheme[..i], &after_scheme[i..]),
            None => (after_scheme, ""),
        };
        if authority.is_empty() {
            return None;
        }
        // Strip optional userinfo (`user:pass@`).
        let hostport = match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        };
        let (host, port) = split_host_port(hostport)?;
        let (path_and_q, fragment) = match rest.find('#') {
            Some(i) => (&rest[..i], Some(String::from(&rest[i + 1..]))),
            None => (rest, None),
        };
        let (raw_path, query) = match path_and_q.find('?') {
            Some(i) => (&path_and_q[..i], Some(String::from(&path_and_q[i + 1..]))),
            None => (path_and_q, None),
        };
        let norm_path = if raw_path.is_empty() {
            String::from("/")
        } else {
            normalize_path(raw_path)
        };
        Some(Self {
            scheme,
            host,
            port,
            path: norm_path,
            query,
            fragment,
        })
    }

    fn effective_port(&self) -> Option<u16> {
        match (self.scheme.as_str(), self.port) {
            ("https", Some(443)) | ("https", None) => Some(443),
            ("http", Some(80)) | ("http", None) => Some(80),
            (_, p) => p,
        }
    }

    fn canonical_origin(&self) -> String {
        let mut out = String::with_capacity(self.scheme.len() + 3 + self.host.len() + 6);
        out.push_str(&self.scheme);
        out.push_str("://");
        out.push_str(&self.host);
        let default_port = match self.scheme.as_str() {
            "https" => Some(443),
            "http" => Some(80),
            _ => None,
        };
        if let Some(p) = self.port {
            if Some(p) != default_port {
                out.push(':');
                push_u16(&mut out, p);
            }
        }
        out
    }

    fn same_origin(&self, other: &Self) -> bool {
        self.scheme == other.scheme
            && self.host == other.host
            && self.effective_port() == other.effective_port()
    }

    fn to_url_string(&self) -> String {
        let mut out = self.canonical_origin();
        out.push_str(&self.path);
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = &self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }
}

fn push_u16(out: &mut String, mut val: u16) {
    let mut buf = [0u8; 5];
    let mut i = 0;
    if val == 0 {
        out.push('0');
        return;
    }
    while val > 0 {
        buf[i] = b'0' + (val % 10) as u8;
        val /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        out.push(buf[i] as char);
    }
}

fn split_host_port(hostport: &str) -> Option<(String, Option<u16>)> {
    if hostport.is_empty() {
        return None;
    }
    if hostport.starts_with('[') {
        let end = hostport.find(']')?;
        let host = hostport[..=end].to_ascii_lowercase();
        let rest = &hostport[end + 1..];
        if rest.is_empty() {
            return Some((host, None));
        }
        let port_str = rest.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if let Some(colon) = hostport.rfind(':') {
        let host = hostport[..colon].to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        let port = hostport[colon + 1..].parse::<u16>().ok()?;
        Some((host, Some(port)))
    } else {
        Some((hostport.to_ascii_lowercase(), None))
    }
}

fn normalize_path(raw: &str) -> String {
    let trailing_slash = raw.ends_with('/') && raw.len() > 1;
    let mut segments: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    if segments.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for seg in segments {
        out.push('/');
        out.push_str(seg);
    }
    if trailing_slash {
        out.push('/');
    }
    out
}

/// Resolves `reference` (absolute, scheme-relative, root-relative, or relative path)
/// against `base_url`.
pub fn resolve_url(base_url: &str, reference: &str) -> Result<String, ManifestError> {
    let ref_trimmed = reference.trim();
    if ref_trimmed.is_empty() {
        return Err(ManifestError::InvalidUrl);
    }
    if ref_trimmed.contains("://") {
        let parsed = ParsedUrl::parse(ref_trimmed).ok_or(ManifestError::InvalidUrl)?;
        return Ok(parsed.to_url_string());
    }
    let base = ParsedUrl::parse(base_url).ok_or(ManifestError::InvalidUrl)?;
    if let Some(rest) = ref_trimmed.strip_prefix("//") {
        let mut combined = String::with_capacity(base.scheme.len() + 3 + rest.len());
        combined.push_str(&base.scheme);
        combined.push_str("://");
        combined.push_str(rest);
        let parsed = ParsedUrl::parse(&combined).ok_or(ManifestError::InvalidUrl)?;
        return Ok(parsed.to_url_string());
    }
    let (ref_no_frag, fragment) = match ref_trimmed.find('#') {
        Some(i) => (&ref_trimmed[..i], Some(String::from(&ref_trimmed[i + 1..]))),
        None => (ref_trimmed, None),
    };
    let (ref_path, query) = match ref_no_frag.find('?') {
        Some(i) => (&ref_no_frag[..i], Some(String::from(&ref_no_frag[i + 1..]))),
        None => (ref_no_frag, None),
    };

    let resolved_path = if ref_path.is_empty() {
        base.path.clone()
    } else if ref_path.starts_with('/') {
        normalize_path(ref_path)
    } else {
        let base_dir = match base.path.rfind('/') {
            Some(i) => &base.path[..=i],
            None => "/",
        };
        let mut joined = String::with_capacity(base_dir.len() + ref_path.len());
        joined.push_str(base_dir);
        joined.push_str(ref_path);
        normalize_path(&joined)
    };

    let resolved = ParsedUrl {
        scheme: base.scheme,
        host: base.host,
        port: base.port,
        path: resolved_path,
        query: if ref_path.is_empty() && query.is_none() {
            base.query
        } else {
            query
        },
        fragment,
    };
    Ok(resolved.to_url_string())
}

/// Extracts the canonical `scheme://host[:port]` origin from an absolute URL.
pub fn extract_origin(url: &str) -> Option<String> {
    ParsedUrl::parse(url).map(|u| u.canonical_origin())
}

/// Resolves a manifest's `start_url` against `manifest_url` and verifies it shares
/// the same origin as `document_url` (falling back to `document_url` when `start_url`
/// is omitted).
pub fn resolve_start_url(
    manifest: &WebAppManifest,
    manifest_url: &str,
    document_url: &str,
) -> Result<String, ManifestError> {
    let doc = ParsedUrl::parse(document_url).ok_or(ManifestError::InvalidUrl)?;
    match manifest.start_url.as_deref() {
        None => Ok(doc.to_url_string()),
        Some(raw_start) => {
            let resolved_str = resolve_url(manifest_url, raw_start)?;
            let resolved = ParsedUrl::parse(&resolved_str).ok_or(ManifestError::InvalidUrl)?;
            if !resolved.same_origin(&doc) {
                return Err(ManifestError::CrossOriginStartUrl);
            }
            Ok(resolved.to_url_string())
        }
    }
}

/// Computes the default W3C scope URL (directory of `start_url` without query/fragment).
fn default_scope_for_start_url(start_url: &ParsedUrl) -> String {
    let dir = match start_url.path.rfind('/') {
        Some(i) => &start_url.path[..=i],
        None => "/",
    };
    let mut out = start_url.canonical_origin();
    out.push_str(dir);
    out
}

/// Resolves a manifest's `scope` against `manifest_url`, falling back to the directory
/// of `resolved_start_url` when `scope` is omitted, cross-origin, or does not contain
/// `resolved_start_url`.
pub fn resolve_scope(
    manifest: &WebAppManifest,
    manifest_url: &str,
    resolved_start_url: &str,
) -> Result<String, ManifestError> {
    let start = ParsedUrl::parse(resolved_start_url).ok_or(ManifestError::InvalidUrl)?;
    let fallback = default_scope_for_start_url(&start);
    let Some(raw_scope) = manifest.scope.as_deref() else {
        return Ok(fallback);
    };
    let Ok(resolved_str) = resolve_url(manifest_url, raw_scope) else {
        return Ok(fallback);
    };
    let Some(mut scope_url) = ParsedUrl::parse(&resolved_str) else {
        return Ok(fallback);
    };
    scope_url.query = None;
    scope_url.fragment = None;
    if !scope_url.same_origin(&start) {
        return Ok(fallback);
    }
    let candidate_scope = scope_url.to_url_string();
    if is_in_scope(&candidate_scope, resolved_start_url) {
        Ok(candidate_scope)
    } else {
        Ok(fallback)
    }
}

/// Returns `true` if `candidate_url` is within `scope_url` (same origin and
/// path-boundary prefix match per W3C Web App Manifest scope rules).
pub fn is_in_scope(scope_url: &str, candidate_url: &str) -> bool {
    let (Some(scope), Some(cand)) = (ParsedUrl::parse(scope_url), ParsedUrl::parse(candidate_url))
    else {
        return false;
    };
    if !scope.same_origin(&cand) {
        return false;
    }
    let scope_path = scope.path.as_str();
    let cand_path = cand.path.as_str();
    if scope_path == "/" {
        return cand_path.starts_with('/');
    }
    if scope_path.ends_with('/') {
        let without_trailing = &scope_path[..scope_path.len() - 1];
        return cand_path == without_trailing || cand_path.starts_with(scope_path);
    }
    if cand_path == scope_path {
        return true;
    }
    if let Some(rest) = cand_path.strip_prefix(scope_path) {
        rest.starts_with('/')
    } else {
        false
    }
}

/// Returns `true` if `url` is a potentially trustworthy secure context
/// (`https://`, or `http://` targeting `localhost`, `*.localhost`, `127.0.0.1`, or `[::1]`).
pub fn is_secure_context(url: &str) -> bool {
    let Some(parsed) = ParsedUrl::parse(url) else {
        return false;
    };
    if parsed.scheme == "https" {
        return true;
    }
    if parsed.scheme == "http" {
        let host = parsed.host.as_str();
        return host == "localhost"
            || host.ends_with(".localhost")
            || host == "127.0.0.1"
            || host == "[::1]";
    }
    false
}

// ---------------------------------------------------------------------------
// DPI-Aware Icon Selection
// ---------------------------------------------------------------------------

/// Selects the best matching [`ManifestIcon`] for a logical `target_px` icon size
/// at `dpi_scale` (e.g. `1.0`, `1.5`, `2.0`, `3.0`) and optional `preferred_purpose`.
///
/// Ranking order for `desired_px = ceil(target_px * max(dpi_scale, 0.5))`:
/// 1. Exact square match (`width == desired_px && height == desired_px`).
/// 2. Scalable vector icon (`IconSize::Any`).
/// 3. Smallest raster icon with `min(width, height) >= desired_px` (avoids upscaling).
/// 4. Largest raster icon with `min(width, height) < desired_px` (closest fallback).
pub fn select_best_icon<'a>(
    icons: &'a [ManifestIcon],
    target_px: u32,
    dpi_scale: f32,
    preferred_purpose: Option<IconPurpose>,
) -> Option<&'a ManifestIcon> {
    if icons.is_empty() || target_px == 0 {
        return None;
    }
    let scale = if dpi_scale.is_finite() && dpi_scale > 0.5 {
        dpi_scale
    } else {
        0.5
    };
    let desired_px = libm::ceilf(target_px as f32 * scale) as u32;

    let mut best: Option<(&'a ManifestIcon, (u8, u32))> = None;
    for icon in icons {
        if let Some(purpose) = preferred_purpose {
            if !icon.has_purpose(purpose) {
                continue;
            }
        }
        let Some(score) = best_size_score_for_icon(icon, desired_px) else {
            continue;
        };
        match best {
            None => best = Some((icon, score)),
            Some((_, best_score)) if score < best_score => best = Some((icon, score)),
            _ => {}
        }
    }
    best.map(|(icon, _)| icon)
}

fn best_size_score_for_icon(icon: &ManifestIcon, desired_px: u32) -> Option<(u8, u32)> {
    let mut best: Option<(u8, u32)> = None;
    for size in &icon.sizes {
        let score = match *size {
            IconSize::Fixed { width, height } if width == desired_px && height == desired_px => {
                (0u8, 0u32)
            }
            IconSize::Any => (1u8, 0u32),
            IconSize::Fixed { width, height } => {
                let dim = width.min(height);
                if dim >= desired_px {
                    (2u8, dim - desired_px)
                } else {
                    (3u8, desired_px - dim)
                }
            }
        };
        match best {
            None => best = Some(score),
            Some(cur) if score < cur => best = Some(score),
            _ => {}
        }
    }
    best
}

// ---------------------------------------------------------------------------
// PWA Installability Evaluator
// ---------------------------------------------------------------------------

/// Specific criteria failures reported by [`InstallabilityReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallabilityIssue {
    InsecureOrigin,
    MissingName,
    MissingStartUrl,
    CrossOriginStartUrl,
    UnsupportedDisplayMode,
    MissingSuitableIcon {
        min_required_px: u32,
        largest_found_px: u32,
    },
    ServiceWorkerNotReady,
}

/// Structured result of evaluating whether a web app is installable as a Kaleidoscope PWA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallabilityReport {
    pub installable: bool,
    pub is_secure_origin: bool,
    pub has_valid_manifest: bool,
    pub has_required_icon: bool,
    pub service_worker_ready: bool,
    pub resolved_start_url: Option<String>,
    pub resolved_scope: Option<String>,
    pub issues: Vec<InstallabilityIssue>,
}

/// Evaluates W3C / Kaleidoscope PWA installability criteria:
/// - Document origin is a secure context (HTTPS or localhost/loopback).
/// - Manifest provides `name` or `short_name`.
/// - Manifest provides a valid same-origin `start_url`.
/// - Effective display mode is `fullscreen`, `standalone`, or `minimal-ui`.
/// - At least one icon is `>= 192px` (or `"any"`).
/// - A controlling Service Worker is active and ready (`service_worker_ready`).
pub fn evaluate_installability(
    manifest: &WebAppManifest,
    manifest_url: &str,
    document_url: &str,
    service_worker_ready: bool,
) -> InstallabilityReport {
    let mut issues = Vec::new();

    let is_secure_origin = is_secure_context(document_url);
    if !is_secure_origin {
        issues.push(InstallabilityIssue::InsecureOrigin);
    }

    let has_name = manifest.title().is_some();
    if !has_name {
        issues.push(InstallabilityIssue::MissingName);
    }

    let resolved_start_url = if manifest.start_url.is_none() {
        issues.push(InstallabilityIssue::MissingStartUrl);
        None
    } else {
        match resolve_start_url(manifest, manifest_url, document_url) {
            Ok(url) => Some(url),
            Err(ManifestError::CrossOriginStartUrl) => {
                issues.push(InstallabilityIssue::CrossOriginStartUrl);
                None
            }
            Err(_) => {
                issues.push(InstallabilityIssue::MissingStartUrl);
                None
            }
        }
    };

    let resolved_scope = resolved_start_url
        .as_deref()
        .and_then(|start| resolve_scope(manifest, manifest_url, start).ok());

    let app_display = manifest.effective_display().is_app_mode();
    if !app_display {
        issues.push(InstallabilityIssue::UnsupportedDisplayMode);
    }

    let has_valid_manifest = has_name && resolved_start_url.is_some() && app_display;

    let has_required_icon = manifest.has_icon_at_least(MIN_INSTALLABLE_ICON_PX);
    if !has_required_icon {
        let largest_found_px = manifest
            .icons
            .iter()
            .map(ManifestIcon::max_square_px)
            .max()
            .unwrap_or(0);
        issues.push(InstallabilityIssue::MissingSuitableIcon {
            min_required_px: MIN_INSTALLABLE_ICON_PX,
            largest_found_px,
        });
    }

    if !service_worker_ready {
        issues.push(InstallabilityIssue::ServiceWorkerNotReady);
    }

    let installable =
        is_secure_origin && has_valid_manifest && has_required_icon && service_worker_ready;

    InstallabilityReport {
        installable,
        is_secure_origin,
        has_valid_manifest,
        has_required_icon,
        service_worker_ready,
        resolved_start_url,
        resolved_scope,
        issues,
    }
}

/// Convenience wrapper that checks whether an active [`ServiceWorkerRegistry`]
/// registration controls the manifest's resolved `start_url` (or `document_url`).
pub fn evaluate_installability_with_registry(
    manifest: &WebAppManifest,
    manifest_url: &str,
    document_url: &str,
    registry: &ServiceWorkerRegistry,
) -> InstallabilityReport {
    let probe_url = resolve_start_url(manifest, manifest_url, document_url)
        .unwrap_or_else(|_| String::from(document_url));
    let sw_ready = registry.match_scope(&probe_url).is_some();
    evaluate_installability(manifest, manifest_url, document_url, sw_ready)
}

// ---------------------------------------------------------------------------
// Minimal `#![no_std]` Recursive-Descent JSON Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum JsonValue {
    Null,
    Bool,
    Number,
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ManifestError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ManifestError::NestingTooDeep);
        }
        self.skip_ws();
        let b = self.peek().ok_or(ManifestError::InvalidJson)?;
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool)
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool)
            }
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            b'-' | b'0'..=b'9' => {
                self.skip_number()?;
                Ok(JsonValue::Number)
            }
            _ => Err(ManifestError::InvalidJson),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), ManifestError> {
        if self.bytes.len().saturating_sub(self.pos) < lit.len() {
            return Err(ManifestError::InvalidJson);
        }
        if &self.bytes[self.pos..self.pos + lit.len()] == lit {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(ManifestError::InvalidJson)
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ManifestError> {
        self.bump(); // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(ManifestError::InvalidJson);
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(ManifestError::InvalidJson);
            }
            let val = self.parse_value(depth)?;
            entries.push((key, val));
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => break,
                _ => return Err(ManifestError::InvalidJson),
            }
        }
        Ok(JsonValue::Object(entries))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, ManifestError> {
        self.bump(); // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => break,
                _ => return Err(ManifestError::InvalidJson),
            }
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, ManifestError> {
        if self.bump() != Some(b'"') {
            return Err(ManifestError::InvalidJson);
        }
        let mut out = String::new();
        while let Some(b) = self.bump() {
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.bump().ok_or(ManifestError::InvalidJson)?;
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
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // UTF-16 high surrogate: expect low surrogate `\uXXXX`.
                                if self.bump() != Some(b'\\') || self.bump() != Some(b'u') {
                                    return Err(ManifestError::InvalidJson);
                                }
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(ManifestError::InvalidJson);
                                }
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(cp).ok_or(ManifestError::InvalidJson)?;
                                out.push(ch);
                            } else {
                                let ch =
                                    char::from_u32(code as u32).ok_or(ManifestError::InvalidJson)?;
                                out.push(ch);
                            }
                        }
                        _ => return Err(ManifestError::InvalidJson),
                    }
                }
                0x00..=0x1F => return Err(ManifestError::InvalidJson),
                _ => {
                    // Decode UTF-8 scalar starting at `self.pos - 1`.
                    let start = self.pos - 1;
                    let rest = core::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| ManifestError::InvalidJson)?;
                    let ch = rest.chars().next().ok_or(ManifestError::InvalidJson)?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(ManifestError::InvalidJson)
    }

    fn parse_hex4(&mut self) -> Result<u16, ManifestError> {
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.bump().ok_or(ManifestError::InvalidJson)?;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(ManifestError::InvalidJson),
            };
            val = (val << 4) | d;
        }
        Ok(val)
    }

    fn skip_number(&mut self) -> Result<(), ManifestError> {
        if self.peek() == Some(b'-') {
            self.bump();
        }
        match self.peek() {
            Some(b'0') => {
                self.bump();
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.bump();
                }
            }
            _ => return Err(ManifestError::InvalidJson),
        }
        if self.peek() == Some(b'.') {
            self.bump();
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(ManifestError::InvalidJson);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.bump();
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.bump();
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(ManifestError::InvalidJson);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.bump();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_worker::ServiceWorkerRegistry;

    const SAMPLE_MANIFEST: &str = r##"{
        "name": "Kaleidoscope Notes",
        "short_name": "Notes",
        "id": "/notes-app",
        "description": "Offline-first encrypted notes",
        "start_url": "/app/?source=pwa",
        "scope": "/app/",
        "display": "standalone",
        "display_override": ["window-controls-overlay", "minimal-ui"],
        "theme_color": "#1E88E5",
        "background_color": "#121216",
        "icons": [
            { "src": "/icons/icon-96.png", "sizes": "96x96", "type": "image/png", "purpose": "any" },
            { "src": "/icons/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any maskable" },
            { "src": "/icons/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" },
            { "src": "/icons/icon.svg", "sizes": "any", "type": "image/svg+xml", "purpose": "monochrome" }
        ],
        "shortcuts": [
            {
                "name": "New Note",
                "short_name": "New",
                "description": "Create a blank note",
                "url": "/app/new",
                "icons": [{ "src": "/icons/new-96.png", "sizes": "96x96" }]
            }
        ],
        "unknown_extra_field": { "nested": [1, 2, true, null, -3.5e2] }
    }"##;

    #[test]
    fn parses_full_w3c_manifest_and_colors() {
        let m = WebAppManifest::parse(SAMPLE_MANIFEST).expect("valid manifest");
        assert_eq!(m.name.as_deref(), Some("Kaleidoscope Notes"));
        assert_eq!(m.short_name.as_deref(), Some("Notes"));
        assert_eq!(m.id.as_deref(), Some("/notes-app"));
        assert_eq!(m.start_url.as_deref(), Some("/app/?source=pwa"));
        assert_eq!(m.scope.as_deref(), Some("/app/"));
        assert_eq!(m.display, DisplayMode::Standalone);
        assert_eq!(
            m.display_override,
            alloc::vec![
                DisplayOverride::WindowControlsOverlay,
                DisplayOverride::MinimalUi
            ]
        );
        assert_eq!(m.effective_display(), DisplayMode::Standalone);
        assert_eq!(m.theme_color_argb(), Some(0xFF1E_88E5));
        assert_eq!(m.background_color_argb(), Some(0xFF12_1216));
        assert_eq!(m.icons.len(), 4);
        assert_eq!(m.shortcuts.len(), 1);
        assert_eq!(m.shortcuts[0].name, "New Note");
        assert_eq!(m.shortcuts[0].url, "/app/new");
        assert_eq!(m.shortcuts[0].icons.len(), 1);
    }

    #[test]
    fn json_parser_handles_escapes_surrogates_and_rejects_malformed() {
        let json = r#"{"name": "Caf\u00e9 \uD83D\uDE80 \"Pro\"", "display": "minimal-ui"}"#;
        let m = WebAppManifest::parse(json).expect("unicode escapes");
        assert_eq!(m.name.as_deref(), Some("Café 🚀 \"Pro\""));
        assert_eq!(m.display, DisplayMode::MinimalUi);

        assert_eq!(WebAppManifest::parse("[]"), Err(ManifestError::InvalidJson));
        assert_eq!(
            WebAppManifest::parse(r#"{"name": "x"} trailing"#),
            Err(ManifestError::InvalidJson)
        );
        assert_eq!(
            WebAppManifest::parse(r#"{"name": "unterminated"#),
            Err(ManifestError::InvalidJson)
        );
    }

    #[test]
    fn css_color_parsing_supports_hex_rgb_rgba_and_named() {
        assert_eq!(parse_css_color("#0f8"), Some(0xFF00_FF88));
        assert_eq!(parse_css_color("#0f8a"), Some(0xAA00_FF88));
        assert_eq!(parse_css_color("#123456"), Some(0xFF12_3456));
        assert_eq!(parse_css_color("#12345680"), Some(0x8012_3456));
        assert_eq!(parse_css_color("rgb(10, 20, 30)"), Some(0xFF0A_141E));
        assert_eq!(parse_css_color("rgba(10, 20, 30, 0.5)"), Some(0x800A_141E));
        assert_eq!(parse_css_color("white"), Some(0xFFFF_FFFF));
        assert_eq!(parse_css_color("transparent"), Some(0x0000_0000));
        assert_eq!(parse_css_color("not-a-color"), None);
    }

    #[test]
    fn icon_dpi_and_purpose_selection_picks_optimal_asset() {
        let m = WebAppManifest::parse(SAMPLE_MANIFEST).unwrap();

        // 96px @ 1.0x -> exact 96x96
        let i1 = select_best_icon(&m.icons, 96, 1.0, Some(IconPurpose::Any)).unwrap();
        assert_eq!(i1.src, "/icons/icon-96.png");

        // 96px @ 2.0x -> desired 192px -> exact 192x192
        let i2 = select_best_icon(&m.icons, 96, 2.0, Some(IconPurpose::Any)).unwrap();
        assert_eq!(i2.src, "/icons/icon-192.png");

        // 128px @ 2.0x -> desired 256px, maskable -> smallest >= 256 is 512x512
        let i3 = select_best_icon(&m.icons, 128, 2.0, Some(IconPurpose::Maskable)).unwrap();
        assert_eq!(i3.src, "/icons/icon-512.png");

        // Monochrome -> scalable SVG "any"
        let i4 = select_best_icon(&m.icons, 64, 3.0, Some(IconPurpose::Monochrome)).unwrap();
        assert_eq!(i4.src, "/icons/icon.svg");

        // 64px @ 2.0x -> desired 128px, Any purpose -> 192x192 beats 96x96 (no upscaling)
        let i5 = select_best_icon(&m.icons, 64, 2.0, Some(IconPurpose::Any)).unwrap();
        assert_eq!(i5.src, "/icons/icon-192.png");
    }

    #[test]
    fn scope_matching_and_url_resolution_enforce_origin_and_boundaries() {
        let m = WebAppManifest::parse(SAMPLE_MANIFEST).unwrap();
        let start = resolve_start_url(
            &m,
            "https://notes.example.com/static/manifest.json",
            "https://notes.example.com/app/index.html",
        )
        .unwrap();
        assert_eq!(start, "https://notes.example.com/app/?source=pwa");

        let scope = resolve_scope(
            &m,
            "https://notes.example.com/static/manifest.json",
            &start,
        )
        .unwrap();
        assert_eq!(scope, "https://notes.example.com/app/");

        assert!(is_in_scope(&scope, "https://notes.example.com/app/"));
        assert!(is_in_scope(&scope, "https://notes.example.com/app/note/42"));
        assert!(is_in_scope(&scope, "https://NOTES.EXAMPLE.COM:443/app"));
        assert!(!is_in_scope(&scope, "https://notes.example.com/app2/home"));
        assert!(!is_in_scope(&scope, "https://notes.example.com/"));
        assert!(!is_in_scope(&scope, "http://notes.example.com/app/"));
        assert!(!is_in_scope(&scope, "https://evil.example.com/app/"));

        // Cross-origin start_url rejected
        let cross = WebAppManifest::parse(
            r#"{"name": "Bad", "start_url": "https://other.example.com/app"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_start_url(
                &cross,
                "https://notes.example.com/manifest.json",
                "https://notes.example.com/"
            ),
            Err(ManifestError::CrossOriginStartUrl)
        );
    }

    #[test]
    fn installability_evaluator_checks_https_manifest_icon_and_sw() {
        let m = WebAppManifest::parse(SAMPLE_MANIFEST).unwrap();

        // Fully installable over HTTPS with active SW
        let mut sw = ServiceWorkerRegistry::new();
        sw.register(
            "https://notes.example.com/app/",
            "https://notes.example.com/app/sw.js",
        )
        .unwrap();
        let ok = evaluate_installability_with_registry(
            &m,
            "https://notes.example.com/manifest.json",
            "https://notes.example.com/app/index.html",
            &sw,
        );
        assert!(ok.installable);
        assert!(ok.issues.is_empty());
        assert_eq!(
            ok.resolved_start_url.as_deref(),
            Some("https://notes.example.com/app/?source=pwa")
        );

        // Localhost HTTP is also a secure context
        assert!(is_secure_context("http://localhost:8080/app"));
        assert!(is_secure_context("http://127.0.0.1:3000/"));
        assert!(is_secure_context("http://[::1]:8000/"));
        assert!(!is_secure_context("http://example.com/app"));

        // Insecure origin + missing SW + small icon + browser display -> reports all issues
        let weak = WebAppManifest::parse(
            r#"{
                "name": "Tiny",
                "start_url": "/index.html",
                "display": "browser",
                "icons": [{ "src": "/tiny.png", "sizes": "64x64" }]
            }"#,
        )
        .unwrap();
        let bad = evaluate_installability(
            &weak,
            "http://example.com/manifest.json",
            "http://example.com/index.html",
            false,
        );
        assert!(!bad.installable);
        assert!(!bad.is_secure_origin);
        assert!(!bad.has_valid_manifest);
        assert!(!bad.has_required_icon);
        assert!(!bad.service_worker_ready);
        assert!(bad.issues.contains(&InstallabilityIssue::InsecureOrigin));
        assert!(bad
            .issues
            .contains(&InstallabilityIssue::UnsupportedDisplayMode));
        assert!(bad.issues.contains(&InstallabilityIssue::MissingSuitableIcon {
            min_required_px: 192,
            largest_found_px: 64,
        }));
        assert!(bad
            .issues
            .contains(&InstallabilityIssue::ServiceWorkerNotReady));
    }
}
