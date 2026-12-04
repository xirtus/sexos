// SPDX-License-Identifier: GPL-3.0-only
//! Native SexOS `SXUI` App-Mode bridge (`#![no_std]` + `alloc`) for Kaleidoscope PWAs.
//!
//! Maps a W3C [`WebAppManifest`] into a native SexOS [`PwaWindowDescriptor`] and
//! manages installed PWA lifecycle, Collar capability profiles, launcher desktop
//! entries, app icon badging, and a permission-gated native notification queue
//! via [`SxuiAppBridge`].

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::pwa_manifest::{
    extract_origin, is_in_scope, resolve_scope, resolve_start_url, resolve_url, select_best_icon,
    DisplayMode, DisplayOverride, IconPurpose, ManifestError, WebAppManifest,
};

/// Default SXUI dark titlebar accent color when `theme_color` is omitted or invalid.
pub const DEFAULT_TITLEBAR_ACCENT_COLOR: u32 = 0xFF1A_1D24;
/// Default SXUI window background color when `background_color` is omitted or invalid.
pub const DEFAULT_WINDOW_BACKGROUND_COLOR: u32 = 0xFF12_1216;
/// Default maximum pending native notifications buffered in [`SxuiAppBridge`].
pub const DEFAULT_MAX_NOTIFICATION_QUEUE: usize = 64;

/// Native SXUI window chrome presentation derived from a PWA's `display` / `display_override`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SxuiChromeStyle {
    /// Completely frameless surface (`fullscreen` or `borderless`).
    Frameless,
    /// Native SexOS app titlebar tinted with `theme_color`, no URL bar or tab strip (`standalone`).
    AppTitlebar,
    /// App titlebar with minimal back/forward/reload controls (`minimal-ui`).
    MinimalControls,
    /// Titlebar controls overlaid onto web content (`window-controls-overlay`).
    WindowControlsOverlay,
    /// Standard Kaleidoscope browser window (`browser`).
    StandardBrowser,
}

impl SxuiChromeStyle {
    /// Derives the SXUI chrome style from a [`WebAppManifest`].
    pub fn from_manifest(manifest: &WebAppManifest) -> Self {
        if let Some(first) = manifest.display_override.first() {
            return match first {
                DisplayOverride::Fullscreen | DisplayOverride::Borderless => Self::Frameless,
                DisplayOverride::WindowControlsOverlay => Self::WindowControlsOverlay,
                DisplayOverride::Standalone | DisplayOverride::Tabbed => Self::AppTitlebar,
                DisplayOverride::MinimalUi => Self::MinimalControls,
                DisplayOverride::Browser => Self::StandardBrowser,
            };
        }
        match manifest.display {
            DisplayMode::Fullscreen => Self::Frameless,
            DisplayMode::Standalone => Self::AppTitlebar,
            DisplayMode::MinimalUi => Self::MinimalControls,
            DisplayMode::Browser => Self::StandardBrowser,
        }
    }
}

/// SexOS Collar sandbox capability profile granted to an installed PWA window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollarCapabilityProfile {
    /// Collar profile identifier (`pwa:<app_id>`).
    pub profile_name: String,
    /// Canonical origin (`scheme://host[:port]`) bound to this Collar profile.
    pub origin: String,
    /// Hardware PKU domain isolation enabled (always `true` for Kaleidoscope PWAs).
    pub pku_isolated: bool,
    /// Outbound network access via `sex-net`.
    pub allow_network: bool,
    /// Persistent origin-scoped storage (Cache API / IndexedDB / OPFS).
    pub allow_storage_persist: bool,
    /// Native SXUI notification dispatch (synchronized with [`NotificationPermission`]).
    pub allow_notifications: bool,
    /// Clipboard read/write capabilities.
    pub allow_clipboard_read: bool,
    pub allow_clipboard_write: bool,
    /// Media capture & geolocation capabilities (denied by default).
    pub allow_audio_capture: bool,
    pub allow_video_capture: bool,
    pub allow_geolocation: bool,
    /// Host filesystem access (denied by default for web apps).
    pub allow_filesystem_ro: bool,
    pub allow_filesystem_rw: bool,
}

impl CollarCapabilityProfile {
    /// Creates a least-privilege Collar profile for an installed PWA.
    pub fn for_pwa(app_id: &str, origin: &str) -> Self {
        Self {
            profile_name: format!("pwa:{app_id}"),
            origin: String::from(origin),
            pku_isolated: true,
            allow_network: true,
            allow_storage_persist: true,
            allow_notifications: false,
            allow_clipboard_read: false,
            allow_clipboard_write: false,
            allow_audio_capture: false,
            allow_video_capture: false,
            allow_geolocation: false,
            allow_filesystem_ro: false,
            allow_filesystem_rw: false,
        }
    }
}

/// A resolved shortcut entry inside a [`LauncherDesktopEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherShortcut {
    pub name: String,
    pub url: String,
    pub icon_src: Option<String>,
}

/// SexOS launcher / desktop entry metadata for an installed PWA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherDesktopEntry {
    pub app_id: String,
    pub name: String,
    pub short_name: String,
    pub comment: Option<String>,
    pub exec_url: String,
    pub scope: String,
    pub icon_src: Option<String>,
    pub theme_color: u32,
    pub shortcuts: Vec<LauncherShortcut>,
}

impl LauncherDesktopEntry {
    /// Serializes this entry to a SexOS `.desktop`-compatible launcher stanza.
    pub fn to_desktop_entry_text(&self) -> String {
        let mut out = String::new();
        out.push_str("[Desktop Entry]\n");
        out.push_str("Type=Application\n");
        out.push_str("Categories=Network;WebApp;SexOS-PWA;\n");
        out.push_str(&format!("X-SexOS-AppId={}\n", self.app_id));
        out.push_str(&format!("Name={}\n", self.name));
        out.push_str(&format!("X-SexOS-ShortName={}\n", self.short_name));
        if let Some(comment) = &self.comment {
            out.push_str(&format!("Comment={comment}\n"));
        }
        out.push_str(&format!(
            "Exec=kaleidoscope --app-id={} --url={}\n",
            self.app_id, self.exec_url
        ));
        out.push_str(&format!("X-SexOS-Scope={}\n", self.scope));
        out.push_str(&format!(
            "X-SexOS-ThemeColor=#{:06X}\n",
            self.theme_color & 0x00FF_FFFF
        ));
        if let Some(icon) = &self.icon_src {
            out.push_str(&format!("Icon={icon}\n"));
        }
        for (idx, sc) in self.shortcuts.iter().enumerate() {
            out.push_str(&format!("\n[Desktop Action shortcut-{idx}]\n"));
            out.push_str(&format!("Name={}\n", sc.name));
            out.push_str(&format!(
                "Exec=kaleidoscope --app-id={} --url={}\n",
                self.app_id, sc.url
            ));
            if let Some(icon) = &sc.icon_src {
                out.push_str(&format!("Icon={icon}\n"));
            }
        }
        out
    }
}

/// Complete native SexOS `SXUI` window descriptor for a PWA in App Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PwaWindowDescriptor {
    /// Deterministic application ID (`pwa-<16 hex>`).
    pub app_id: String,
    /// Full window title.
    pub title: String,
    /// Compact label for docks/taskbars.
    pub short_title: String,
    /// Resolved absolute `start_url`.
    pub start_url: String,
    /// Resolved absolute `scope`.
    pub scope: String,
    /// Canonical origin (`scheme://host[:port]`).
    pub origin: String,
    /// Native SXUI chrome presentation mode.
    pub chrome_style: SxuiChromeStyle,
    /// Whether the window launches fullscreen.
    pub fullscreen: bool,
    /// Titlebar accent color (`0xAARRGGBB`) derived from `theme_color`.
    pub titlebar_accent_color: u32,
    /// High-contrast titlebar text/icon color (`0xFFFFFFFF` or `0xFF111111`).
    pub titlebar_foreground_color: u32,
    /// Splash/window background color (`0xAARRGGBB`) derived from `background_color`.
    pub background_color: u32,
    /// Resolved best-match icon URL for the requested target DPI.
    pub icon_src: Option<String>,
    /// Collar sandbox capability profile bound to this app.
    pub collar_profile: CollarCapabilityProfile,
    /// Launcher desktop entry definition.
    pub desktop_entry: LauncherDesktopEntry,
    /// Current app icon badge (`None` = cleared, `Some(0)` = dot/flag, `Some(n)` = count).
    pub badge_count: Option<u32>,
}

/// Web Notifications API permission state for an installed PWA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotificationPermission {
    /// User has not yet decided; notifications are blocked until granted.
    #[default]
    Default,
    /// User explicitly granted notification dispatch.
    Granted,
    /// User explicitly denied notification dispatch.
    Denied,
}

/// A native SXUI notification queued for OS notification daemon dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PwaNotification {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub body: String,
    pub tag: Option<String>,
    pub icon_src: Option<String>,
    pub action_url: Option<String>,
    pub silent: bool,
    pub timestamp_ms: u64,
}

/// Errors returned by [`SxuiAppBridge`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    InvalidManifest(ManifestError),
    AppNotInstalled,
    AppAlreadyInstalled,
    NotificationPermissionDenied,
    NotificationPermissionNotGranted,
    NotificationQueueFull,
    OutOfScopeNavigation,
}

impl From<ManifestError> for BridgeError {
    fn from(err: ManifestError) -> Self {
        Self::InvalidManifest(err)
    }
}

/// Computes a deterministic 64-bit FNV-1a app identifier (`pwa-<16 hex>`) from
/// the manifest's resolved `id` (if present) or canonical `start_url`.
pub fn derive_pwa_app_id(canonical_id_or_start_url: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in canonical_id_or_start_url.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("pwa-{h:016x}")
}

/// Computes a high-contrast foreground color (`0xFF111111` on light backgrounds,
/// `0xFFFFFFFF` on dark backgrounds) using integer Rec.709 luminance.
pub const fn contrasting_foreground(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    // 0.2126*R + 0.7152*G + 0.0722*B scaled by 10000.
    let luma = 2126 * r + 7152 * g + 722 * b;
    if luma >= 1_400_000 {
        0xFF11_1111
    } else {
        0xFFFF_FFFF
    }
}

/// Native SexOS `SXUI` App-Mode bridge managing installed PWAs, badges,
/// Collar profiles, and native notification dispatch.
#[derive(Debug, Clone)]
pub struct SxuiAppBridge {
    apps: BTreeMap<String, PwaWindowDescriptor>,
    permissions: BTreeMap<String, NotificationPermission>,
    notifications: VecDeque<PwaNotification>,
    max_queue_len: usize,
    next_notification_id: u64,
}

impl Default for SxuiAppBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl SxuiAppBridge {
    /// Creates an empty bridge with [`DEFAULT_MAX_NOTIFICATION_QUEUE`] capacity.
    pub fn new() -> Self {
        Self::with_queue_capacity(DEFAULT_MAX_NOTIFICATION_QUEUE)
    }

    /// Creates an empty bridge with a custom bounded notification queue capacity.
    pub fn with_queue_capacity(max_queue_len: usize) -> Self {
        Self {
            apps: BTreeMap::new(),
            permissions: BTreeMap::new(),
            notifications: VecDeque::new(),
            max_queue_len: max_queue_len.max(1),
            next_notification_id: 1,
        }
    }

    /// Builds a [`PwaWindowDescriptor`] from a parsed [`WebAppManifest`], resolving
    /// `start_url`, `scope`, icon DPI asset, shortcuts, Collar profile, and desktop entry.
    pub fn build_window_descriptor(
        manifest: &WebAppManifest,
        manifest_url: &str,
        document_url: &str,
        icon_target_px: u32,
        dpi_scale: f32,
    ) -> Result<PwaWindowDescriptor, BridgeError> {
        let start_url = resolve_start_url(manifest, manifest_url, document_url)?;
        let scope = resolve_scope(manifest, manifest_url, &start_url)?;
        let origin = extract_origin(&start_url).ok_or(ManifestError::InvalidUrl)?;

        let id_seed = match manifest.id.as_deref() {
            Some(raw_id) => resolve_url(&origin, raw_id).unwrap_or_else(|_| start_url.clone()),
            None => start_url.clone(),
        };
        let app_id = derive_pwa_app_id(&id_seed);

        let title = String::from(manifest.title().unwrap_or(&origin));
        let short_title = String::from(manifest.label().unwrap_or(&title));

        let chrome_style = SxuiChromeStyle::from_manifest(manifest);
        let fullscreen = matches!(chrome_style, SxuiChromeStyle::Frameless);

        let titlebar_accent_color = manifest
            .theme_color_argb()
            .unwrap_or(DEFAULT_TITLEBAR_ACCENT_COLOR);
        let titlebar_foreground_color = contrasting_foreground(titlebar_accent_color);
        let background_color = manifest
            .background_color_argb()
            .unwrap_or(DEFAULT_WINDOW_BACKGROUND_COLOR);

        let icon_src = select_best_icon(
            &manifest.icons,
            icon_target_px,
            dpi_scale,
            Some(IconPurpose::Maskable),
        )
        .or_else(|| select_best_icon(&manifest.icons, icon_target_px, dpi_scale, None))
        .and_then(|icon| resolve_url(manifest_url, &icon.src).ok());

        let mut shortcuts = Vec::new();
        for sc in &manifest.shortcuts {
            if let Ok(resolved_sc_url) = resolve_url(manifest_url, &sc.url) {
                if is_in_scope(&scope, &resolved_sc_url) {
                    let sc_icon = select_best_icon(&sc.icons, icon_target_px, dpi_scale, None)
                        .and_then(|icon| resolve_url(manifest_url, &icon.src).ok());
                    shortcuts.push(LauncherShortcut {
                        name: sc.name.clone(),
                        url: resolved_sc_url,
                        icon_src: sc_icon,
                    });
                }
            }
        }

        let collar_profile = CollarCapabilityProfile::for_pwa(&app_id, &origin);
        let desktop_entry = LauncherDesktopEntry {
            app_id: app_id.clone(),
            name: title.clone(),
            short_name: short_title.clone(),
            comment: manifest.description.clone(),
            exec_url: start_url.clone(),
            scope: scope.clone(),
            icon_src: icon_src.clone(),
            theme_color: titlebar_accent_color,
            shortcuts,
        };

        Ok(PwaWindowDescriptor {
            app_id,
            title,
            short_title,
            start_url,
            scope,
            origin,
            chrome_style,
            fullscreen,
            titlebar_accent_color,
            titlebar_foreground_color,
            background_color,
            icon_src,
            collar_profile,
            desktop_entry,
            badge_count: None,
        })
    }

    /// Registers an already-constructed [`PwaWindowDescriptor`].
    pub fn install_app(&mut self, descriptor: PwaWindowDescriptor) -> Result<String, BridgeError> {
        if self.apps.contains_key(&descriptor.app_id) {
            return Err(BridgeError::AppAlreadyInstalled);
        }
        let id = descriptor.app_id.clone();
        self.permissions
            .insert(id.clone(), NotificationPermission::Default);
        self.apps.insert(id.clone(), descriptor);
        Ok(id)
    }

    /// Builds and installs a PWA directly from a [`WebAppManifest`].
    pub fn install_from_manifest(
        &mut self,
        manifest: &WebAppManifest,
        manifest_url: &str,
        document_url: &str,
        icon_target_px: u32,
        dpi_scale: f32,
    ) -> Result<String, BridgeError> {
        let desc = Self::build_window_descriptor(
            manifest,
            manifest_url,
            document_url,
            icon_target_px,
            dpi_scale,
        )?;
        self.install_app(desc)
    }

    /// Uninstalls a PWA, clearing its permission state and any queued notifications.
    pub fn uninstall_app(&mut self, app_id: &str) -> Result<PwaWindowDescriptor, BridgeError> {
        let removed = self.apps.remove(app_id).ok_or(BridgeError::AppNotInstalled)?;
        self.permissions.remove(app_id);
        self.notifications.retain(|n| n.app_id != app_id);
        Ok(removed)
    }

    /// Looks up an installed PWA descriptor by `app_id`.
    pub fn get_app(&self, app_id: &str) -> Option<&PwaWindowDescriptor> {
        self.apps.get(app_id)
    }

    /// Returns all installed PWA descriptors in deterministic `app_id` order.
    pub fn installed_apps(&self) -> Vec<&PwaWindowDescriptor> {
        self.apps.values().collect()
    }

    /// Returns `true` if navigating to `url` stays inside the app's SXUI window
    /// (in-scope); out-of-scope URLs should be handed off to the standard browser.
    pub fn should_open_in_app_window(&self, app_id: &str, url: &str) -> bool {
        self.apps
            .get(app_id)
            .is_some_and(|app| is_in_scope(&app.scope, url))
    }

    /// Sets or clears the app's launcher/dock badge (`Some(n)` sets, `None` clears).
    pub fn set_badge(&mut self, app_id: &str, count: Option<u32>) -> Result<(), BridgeError> {
        let app = self
            .apps
            .get_mut(app_id)
            .ok_or(BridgeError::AppNotInstalled)?;
        app.badge_count = count;
        Ok(())
    }

    /// Clears the app's launcher/dock badge.
    pub fn clear_badge(&mut self, app_id: &str) -> Result<(), BridgeError> {
        self.set_badge(app_id, None)
    }

    /// Returns the current badge count for `app_id`, if installed and set.
    pub fn badge_count(&self, app_id: &str) -> Option<u32> {
        self.apps.get(app_id).and_then(|app| app.badge_count)
    }

    /// Returns the current notification permission state for `app_id`.
    pub fn notification_permission(&self, app_id: &str) -> NotificationPermission {
        self.permissions
            .get(app_id)
            .copied()
            .unwrap_or(NotificationPermission::Default)
    }

    /// Updates notification permission for `app_id` and synchronizes its Collar capability bit.
    pub fn set_notification_permission(
        &mut self,
        app_id: &str,
        permission: NotificationPermission,
    ) -> Result<(), BridgeError> {
        let app = self
            .apps
            .get_mut(app_id)
            .ok_or(BridgeError::AppNotInstalled)?;
        self.permissions.insert(String::from(app_id), permission);
        app.collar_profile.allow_notifications = permission == NotificationPermission::Granted;
        Ok(())
    }

    /// Enqueues a native SXUI notification for an installed PWA.
    ///
    /// - Requires `NotificationPermission::Granted`.
    /// - If `action_url` is provided, verifies it is within the app's scope.
    /// - If `tag` matches an existing queued notification for the same `app_id`,
    ///   replaces that notification in-place (Web Notifications API tag semantics).
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_notification(
        &mut self,
        app_id: &str,
        title: &str,
        body: &str,
        tag: Option<&str>,
        action_url: Option<&str>,
        silent: bool,
        timestamp_ms: u64,
    ) -> Result<u64, BridgeError> {
        let app = self.apps.get(app_id).ok_or(BridgeError::AppNotInstalled)?;
        match self.notification_permission(app_id) {
            NotificationPermission::Granted => {}
            NotificationPermission::Denied => {
                return Err(BridgeError::NotificationPermissionDenied);
            }
            NotificationPermission::Default => {
                return Err(BridgeError::NotificationPermissionNotGranted);
            }
        }
        let resolved_action = match action_url {
            Some(url) => {
                if !is_in_scope(&app.scope, url) {
                    return Err(BridgeError::OutOfScopeNavigation);
                }
                Some(String::from(url))
            }
            None => None,
        };

        let id = self.next_notification_id;
        self.next_notification_id = self.next_notification_id.wrapping_add(1);

        let notif = PwaNotification {
            id,
            app_id: String::from(app_id),
            title: String::from(title),
            body: String::from(body),
            tag: tag.map(String::from),
            icon_src: app.icon_src.clone(),
            action_url: resolved_action,
            silent,
            timestamp_ms,
        };

        if let Some(tag_str) = tag {
            if let Some(existing) = self
                .notifications
                .iter_mut()
                .find(|n| n.app_id == app_id && n.tag.as_deref() == Some(tag_str))
            {
                *existing = notif;
                return Ok(id);
            }
        }

        if self.notifications.len() >= self.max_queue_len {
            return Err(BridgeError::NotificationQueueFull);
        }
        self.notifications.push_back(notif);
        Ok(id)
    }

    /// Number of queued notifications waiting for SXUI dispatch.
    pub fn pending_notification_count(&self) -> usize {
        self.notifications.len()
    }

    /// Pops the oldest pending notification for SXUI dispatch.
    pub fn pop_notification(&mut self) -> Option<PwaNotification> {
        self.notifications.pop_front()
    }

    /// Drains all pending notifications in FIFO order.
    pub fn drain_notifications(&mut self) -> Vec<PwaNotification> {
        self.notifications.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT_MANIFEST: &str = r##"{
        "name": "Silk Chat",
        "short_name": "Chat",
        "id": "/chat",
        "description": "Encrypted team messaging",
        "start_url": "/chat/inbox",
        "scope": "/chat/",
        "display": "standalone",
        "theme_color": "#0F172A",
        "background_color": "#020617",
        "icons": [
            { "src": "/icons/chat-192.png", "sizes": "192x192", "purpose": "any" },
            { "src": "/icons/chat-256-mask.png", "sizes": "256x256", "purpose": "maskable" }
        ],
        "shortcuts": [
            { "name": "Direct Messages", "url": "/chat/dm" },
            { "name": "Escaped Out Of Scope", "url": "https://evil.example.com/phish" }
        ]
    }"##;

    #[test]
    fn builds_sxui_window_descriptor_collar_profile_and_desktop_entry() {
        let m = WebAppManifest::parse(CHAT_MANIFEST).unwrap();
        let desc = SxuiAppBridge::build_window_descriptor(
            &m,
            "https://chat.sexos.dev/manifest.json",
            "https://chat.sexos.dev/chat/inbox",
            128,
            2.0,
        )
        .unwrap();

        assert!(desc.app_id.starts_with("pwa-"));
        assert_eq!(desc.title, "Silk Chat");
        assert_eq!(desc.short_title, "Chat");
        assert_eq!(desc.chrome_style, SxuiChromeStyle::AppTitlebar);
        assert!(!desc.fullscreen);
        assert_eq!(desc.titlebar_accent_color, 0xFF0F_172A);
        // Dark accent -> white foreground text
        assert_eq!(desc.titlebar_foreground_color, 0xFFFF_FFFF);
        assert_eq!(desc.background_color, 0xFF02_0617);
        assert_eq!(
            desc.icon_src.as_deref(),
            Some("https://chat.sexos.dev/icons/chat-256-mask.png")
        );

        // Collar least-privilege defaults
        assert!(desc.collar_profile.pku_isolated);
        assert!(desc.collar_profile.allow_network);
        assert!(desc.collar_profile.allow_storage_persist);
        assert!(!desc.collar_profile.allow_notifications);
        assert!(!desc.collar_profile.allow_filesystem_rw);
        assert_eq!(desc.collar_profile.origin, "https://chat.sexos.dev");

        // Out-of-scope shortcut filtered out; in-scope shortcut retained
        assert_eq!(desc.desktop_entry.shortcuts.len(), 1);
        assert_eq!(desc.desktop_entry.shortcuts[0].name, "Direct Messages");

        let desktop_txt = desc.desktop_entry.to_desktop_entry_text();
        assert!(desktop_txt.contains("[Desktop Entry]"));
        assert!(desktop_txt.contains("Name=Silk Chat"));
        assert!(desktop_txt.contains("X-SexOS-ThemeColor=#0F172A"));
        assert!(desktop_txt.contains("[Desktop Action shortcut-0]"));
    }

    #[test]
    fn maps_display_modes_and_light_accent_foreground_contrast() {
        let fs_m = WebAppManifest::parse(
            r##"{"name": "Game", "start_url": "/", "display": "fullscreen", "theme_color": "#F8FAFC"}"##,
        )
        .unwrap();
        let fs_desc = SxuiAppBridge::build_window_descriptor(
            &fs_m,
            "https://play.sexos.dev/manifest.json",
            "https://play.sexos.dev/",
            64,
            1.0,
        )
        .unwrap();
        assert_eq!(fs_desc.chrome_style, SxuiChromeStyle::Frameless);
        assert!(fs_desc.fullscreen);
        // Light accent -> dark foreground text
        assert_eq!(fs_desc.titlebar_foreground_color, 0xFF11_1111);

        let wco_m = WebAppManifest::parse(
            r#"{"name": "IDE", "start_url": "/", "display": "standalone", "display_override": ["window-controls-overlay"]}"#,
        )
        .unwrap();
        let wco_desc = SxuiAppBridge::build_window_descriptor(
            &wco_m,
            "https://ide.sexos.dev/manifest.json",
            "https://ide.sexos.dev/",
            64,
            1.0,
        )
        .unwrap();
        assert_eq!(wco_desc.chrome_style, SxuiChromeStyle::WindowControlsOverlay);
    }

    #[test]
    fn badge_scope_routing_and_notification_queue_lifecycle() {
        let m = WebAppManifest::parse(CHAT_MANIFEST).unwrap();
        let mut bridge = SxuiAppBridge::with_queue_capacity(2);
        let app_id = bridge
            .install_from_manifest(
                &m,
                "https://chat.sexos.dev/manifest.json",
                "https://chat.sexos.dev/chat/inbox",
                128,
                2.0,
            )
            .unwrap();

        // Scope routing
        assert!(bridge.should_open_in_app_window(&app_id, "https://chat.sexos.dev/chat/room/7"));
        assert!(!bridge.should_open_in_app_window(&app_id, "https://chat.sexos.dev/docs"));

        // Badging
        assert_eq!(bridge.badge_count(&app_id), None);
        bridge.set_badge(&app_id, Some(5)).unwrap();
        assert_eq!(bridge.badge_count(&app_id), Some(5));
        bridge.clear_badge(&app_id).unwrap();
        assert_eq!(bridge.badge_count(&app_id), None);

        // Permission gates notification dispatch
        assert_eq!(
            bridge.enqueue_notification(&app_id, "Hi", "Msg", None, None, false, 100),
            Err(BridgeError::NotificationPermissionNotGranted)
        );
        bridge
            .set_notification_permission(&app_id, NotificationPermission::Denied)
            .unwrap();
        assert_eq!(
            bridge.enqueue_notification(&app_id, "Hi", "Msg", None, None, false, 101),
            Err(BridgeError::NotificationPermissionDenied)
        );

        // Grant permission -> syncs Collar capability bit
        bridge
            .set_notification_permission(&app_id, NotificationPermission::Granted)
            .unwrap();
        assert!(bridge.get_app(&app_id).unwrap().collar_profile.allow_notifications);

        // Out-of-scope action URL rejected
        assert_eq!(
            bridge.enqueue_notification(
                &app_id,
                "Bad",
                "Phish",
                None,
                Some("https://evil.example.com/"),
                false,
                102
            ),
            Err(BridgeError::OutOfScopeNavigation)
        );

        // Tag deduplication replaces in-place without consuming extra slot
        let id1 = bridge
            .enqueue_notification(
                &app_id,
                "Alice",
                "First",
                Some("dm-alice"),
                Some("https://chat.sexos.dev/chat/dm/alice"),
                false,
                200,
            )
            .unwrap();
        let id2 = bridge
            .enqueue_notification(
                &app_id,
                "Alice",
                "Updated",
                Some("dm-alice"),
                Some("https://chat.sexos.dev/chat/dm/alice"),
                true,
                250,
            )
            .unwrap();
        assert_ne!(id1, id2);
        assert_eq!(bridge.pending_notification_count(), 1);

        // Second distinct notification fills capacity=2; third is rejected
        bridge
            .enqueue_notification(&app_id, "Bob", "Ping", None, None, false, 300)
            .unwrap();
        assert_eq!(
            bridge.enqueue_notification(&app_id, "Cara", "Overflow", None, None, false, 400),
            Err(BridgeError::NotificationQueueFull)
        );

        let drained = bridge.drain_notifications();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].body, "Updated");
        assert!(drained[0].silent);
        assert_eq!(drained[1].title, "Bob");
        assert_eq!(bridge.pending_notification_count(), 0);

        // Uninstall removes app and clears state
        bridge.uninstall_app(&app_id).unwrap();
        assert!(bridge.get_app(&app_id).is_none());
        assert_eq!(
            bridge.notification_permission(&app_id),
            NotificationPermission::Default
        );
    }
}
