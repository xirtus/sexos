//! Shell-owned Alt shortcuts: Alt+Tab (Shift+Alt+Tab back; Escape cancels,
//! letting go of Alt keeps the choice), and Alt+= / Alt+- / Alt+0 for the focused
//! window's text size, and Ctrl+Alt+= / Ctrl+Alt+- / Ctrl+Alt+0 for the whole
//! screen's scale (HiDPI). App-local Tab and editor modifiers stay local. The volume
//! and mute keys always belong to Shell.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Pass,
    Consume,
    /// The window switcher: +1 the next window, -1 the previous one.
    Switch(i8),
    /// The switcher ends: true keeps the selected window, false goes back.
    SwitchEnd(bool),
    /// +1 larger, -1 smaller, 0 back to the default size.
    TextZoom(i8),
    /// The whole desktop's scale: +1 larger, -1 smaller, 0 the screen's own.
    DisplayScale(i8),
    /// Master volume by this many percent; 0 toggles mute.
    Volume(i8),
    /// Panel backlight one step: true brighter, false darker.
    Brightness(bool),
    /// Master microphone gain by this many percent; 0 toggles microphone mute.
    MicVolume(i8),
    /// The Bluetooth key (F9 on the Alienware x17): Bluetooth on or off.
    Bluetooth,
    /// Alt+F4: close the focused window (KDE / standard desktop).
    Close,
    /// Alt+F10: maximize or restore the focused window (KDE / standard desktop).
    ToggleMaximize,
    /// Alt+Space: open or close the frosted Candy Lavender Spotlight launcher.
    Spotlight,
}

/// Media key codes, as `sex_pdx::app_key` names them (kept here so this file builds alone).
pub const KEY_MUTE: u8 = 0x75;
pub const KEY_VOLUME_DOWN: u8 = 0x76;
pub const KEY_VOLUME_UP: u8 = 0x77;
pub const KEY_BRIGHTNESS_DOWN: u8 = 0x7B;
pub const KEY_BRIGHTNESS_UP: u8 = 0x7D;
pub const KEY_MIC_MUTE: u8 = 0x79;
/// The Bluetooth key (F9 on the Alienware x17): Input gives it this code (a keyboard
/// driver sends reserved usage 0xEF). Shell turns Bluetooth on or off; programs never see it.
pub const KEY_BLUETOOTH: u8 = 0x74;
/// Set-1 codes for Alt+F4, Alt+F10, and Alt+Space.
pub const KEY_F4: u8 = 0x3E;
pub const KEY_F10: u8 = 0x44;
pub const KEY_SPACE: u8 = 0x39;

/// One volume key press (or repeat) moves the master volume this far.
pub const VOLUME_STEP: i8 = 5;
pub struct Keys {
    alt: bool,
    ctrl: bool,
    shift: bool,
    /// Alt+Tab opened the switcher and Alt is still held.
    switching: bool,
    /// A key pressed with Alt, whose repeat and release Shell keeps from the app.
    captured: Option<u8>,
}
impl Keys {
    pub const fn new() -> Self {
        Self {
            alt: false,
            ctrl: false,
            shift: false,
            switching: false,
            captured: None,
        }
    }
    pub fn event(&mut self, code: u8, value: u64) -> Action {
        // Volume & mic mute keys: presses and repeats step, mutes toggle once, releases are Shell's.
        if code == KEY_MIC_MUTE {
            return if value == 1 { Action::MicVolume(0) } else { Action::Consume };
        }
        let volume = match code {
            KEY_VOLUME_UP => Some(VOLUME_STEP),
            KEY_VOLUME_DOWN => Some(-VOLUME_STEP),
            KEY_MUTE => Some(0),
            _ => None,
        };
        // Brightness keys: presses and repeats step the backlight; releases are Shell's.
        if matches!(code, KEY_BRIGHTNESS_DOWN | KEY_BRIGHTNESS_UP) {
            return if value == 1 || value == 2 { Action::Brightness(code == KEY_BRIGHTNESS_UP) } else { Action::Consume };
        }
        // The Bluetooth key toggles once per press; repeats and releases are Shell's.
        if code == KEY_BLUETOOTH {
            return if value == 1 { Action::Bluetooth } else { Action::Consume };
        }
        if let Some(step) = volume {
            return match value {
                1 => if self.ctrl && step != 0 { Action::MicVolume(step) } else { Action::Volume(step) },
                2 if step != 0 => if self.ctrl { Action::MicVolume(step) } else { Action::Volume(step) },
                _ => Action::Consume,
            };
        }
        // While the switcher is up, Escape cancels and the arrows step.
        if self.switching && value != 0 {
            match code {
                0x01 if value == 1 => { self.switching = false; return Action::SwitchEnd(false); }
                0x4B => return Action::Switch(-1),
                0x4D => return Action::Switch(1),
                0x01 => return Action::Consume,
                _ => {}
            }
        }
        if self.switching && matches!(code, 0x01 | 0x4B | 0x4D) {
            return Action::Consume;
        }
        // Ctrl stays the app's too; Shell only notes it for Ctrl+Alt shortcuts.
        // Right Ctrl (0x61) too: Input gives it the USB code so AltGr is distinct.
        if code == 0x1D || code == 0x61 {
            self.ctrl = value != 0;
            return Action::Pass;
        }
        // Repeats pass through, except a held zoom shortcut's.
        if value > 2 || (value == 2 && self.captured != Some(code)) {
            return Action::Pass;
        }
        if code == 0x38 {
            self.alt = value == 1;
            if value == 0 && core::mem::replace(&mut self.switching, false) {
                return Action::SwitchEnd(true);
            }
            return Action::Consume;
        }
        // Shift stays the app's; Shell notes it for Shift+Alt+Tab.
        if code == 0x2A || code == 0x36 {
            self.shift = value != 0;
            return Action::Pass;
        }
        let zoom = match code {
            0x0D => Some(1),  // =
            0x0C => Some(-1), // -
            0x0B => Some(0),  // 0
            _ => None,
        };
        let is_alt_wm = matches!(code, KEY_F4 | KEY_F10 | KEY_SPACE);
        if code != 0x0F && zoom.is_none() && !is_alt_wm {
            return Action::Pass;
        }
        if self.captured == Some(code) {
            if value == 0 {
                self.captured = None;
                return Action::Consume;
            }
            // Holding Alt+= keeps growing; Tab/F4/F10/Space repeats stay consumed.
            // Scale steps are big; only text zoom repeats.
            return match zoom { Some(step) if step != 0 && self.alt && !self.ctrl => Action::TextZoom(step), _ => Action::Consume };
        }
        if value != 1 || !self.alt {
            return Action::Pass;
        }
        self.captured = Some(code);
        if code == KEY_F4 && !self.ctrl {
            return Action::Close;
        }
        if code == KEY_F10 && !self.ctrl {
            return Action::ToggleMaximize;
        }
        if code == KEY_SPACE && !self.ctrl {
            return Action::Spotlight;
        }
        match zoom {
            Some(step) if self.ctrl => Action::DisplayScale(step),
            Some(step) => Action::TextZoom(step),
            None => {
                self.switching = true;
                Action::Switch(if self.shift { -1 } else { 1 })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alt_shortcuts_are_shells_and_plain_keys_are_the_apps() {
        let mut k = Keys::new();
        assert_eq!(k.event(0x0D, 1), Action::Pass);
        assert_eq!(k.event(0x0D, 0), Action::Pass);
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x0D, 1), Action::TextZoom(1));
        assert_eq!(k.event(0x0D, 2), Action::TextZoom(1));
        assert_eq!(k.event(0x0D, 0), Action::Consume);
        assert_eq!(k.event(0x0C, 1), Action::TextZoom(-1));
        assert_eq!(k.event(0x38, 0), Action::Consume);
        // Released after Alt: the app still never sees half a shortcut.
        assert_eq!(k.event(0x0C, 0), Action::Consume);
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x0B, 1), Action::TextZoom(0));
        assert_eq!(k.event(0x0B, 0), Action::Consume);
        assert_eq!(k.event(KEY_VOLUME_UP, 1), Action::Volume(VOLUME_STEP));
        assert_eq!(k.event(KEY_VOLUME_UP, 2), Action::Volume(VOLUME_STEP));
        assert_eq!(k.event(KEY_VOLUME_UP, 0), Action::Consume);
        assert_eq!(k.event(KEY_VOLUME_DOWN, 1), Action::Volume(-VOLUME_STEP));
        assert_eq!(k.event(KEY_BRIGHTNESS_UP, 1), Action::Brightness(true));
        assert_eq!(k.event(KEY_BRIGHTNESS_DOWN, 2), Action::Brightness(false));
        assert_eq!(k.event(KEY_BRIGHTNESS_DOWN, 0), Action::Consume);
        assert_eq!(k.event(KEY_BLUETOOTH, 1), Action::Bluetooth);
        assert_eq!(k.event(KEY_BLUETOOTH, 2), Action::Consume, "held: one toggle");
        assert_eq!(k.event(KEY_BLUETOOTH, 0), Action::Consume);
        assert_eq!(k.event(KEY_MUTE, 1), Action::Volume(0));
        assert_eq!(k.event(KEY_MUTE, 2), Action::Consume);
        assert_eq!(k.event(0x0F, 1), Action::Switch(1));
        assert_eq!(k.event(0x0F, 0), Action::Consume);
        assert_eq!(k.event(0x1E, 1), Action::Pass);
    }
    #[test]
    fn alt_tab_switcher_steps_and_ends_with_alt_or_escape() {
        let mut k = Keys::new();
        // Plain Tab and Escape stay the app's.
        assert_eq!(k.event(0x0F, 1), Action::Pass);
        assert_eq!(k.event(0x0F, 0), Action::Pass);
        assert_eq!(k.event(0x01, 1), Action::Pass);
        assert_eq!(k.event(0x01, 0), Action::Pass);
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x0F, 1), Action::Switch(1));
        assert_eq!(k.event(0x0F, 0), Action::Consume);
        assert_eq!(k.event(0x0F, 1), Action::Switch(1));
        assert_eq!(k.event(0x0F, 0), Action::Consume);
        assert_eq!(k.event(0x2A, 1), Action::Pass);
        assert_eq!(k.event(0x0F, 1), Action::Switch(-1));
        assert_eq!(k.event(0x0F, 0), Action::Consume);
        assert_eq!(k.event(0x2A, 0), Action::Pass);
        assert_eq!(k.event(0x4D, 1), Action::Switch(1));
        assert_eq!(k.event(0x4D, 2), Action::Switch(1));
        assert_eq!(k.event(0x4D, 0), Action::Consume);
        assert_eq!(k.event(0x4B, 1), Action::Switch(-1));
        assert_eq!(k.event(0x4B, 0), Action::Consume);
        assert_eq!(k.event(0x38, 0), Action::SwitchEnd(true));
        // Escape goes back and Alt's release is then plain.
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x0F, 1), Action::Switch(1));
        assert_eq!(k.event(0x0F, 0), Action::Consume);
        assert_eq!(k.event(0x01, 1), Action::SwitchEnd(false));
        assert_eq!(k.event(0x01, 0), Action::Pass);
        assert_eq!(k.event(0x38, 0), Action::Consume);
        // Alt with arrows alone is not the switcher's.
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x4D, 1), Action::Pass);
        assert_eq!(k.event(0x38, 0), Action::Consume);
    }
    #[test]
    fn ctrl_alt_steps_the_screen_scale_once_per_press() {
        let mut k = Keys::new();
        assert_eq!(k.event(0x1D, 1), Action::Pass);
        assert_eq!(k.event(0x38, 1), Action::Consume);
        assert_eq!(k.event(0x0D, 1), Action::DisplayScale(1));
        assert_eq!(k.event(0x0D, 2), Action::Consume);
        assert_eq!(k.event(0x0D, 0), Action::Consume);
        assert_eq!(k.event(0x0C, 1), Action::DisplayScale(-1));
        assert_eq!(k.event(0x0C, 0), Action::Consume);
        assert_eq!(k.event(0x0B, 1), Action::DisplayScale(0));
        assert_eq!(k.event(0x0B, 0), Action::Consume);
        assert_eq!(k.event(0x1D, 0), Action::Pass);
        assert_eq!(k.event(0x0D, 1), Action::TextZoom(1));
    }
    #[test]
    fn mic_mute_and_ctrl_volume_keys_control_microphone() {
        let mut k = Keys::new();
        assert_eq!(k.event(KEY_MIC_MUTE, 1), Action::MicVolume(0));
        assert_eq!(k.event(KEY_MIC_MUTE, 2), Action::Consume);
        assert_eq!(k.event(KEY_MIC_MUTE, 0), Action::Consume);
        // Ctrl+VolumeUp/Down steps mic gain; plain VolumeUp/Down still steps speaker.
        assert_eq!(k.event(0x1D, 1), Action::Pass);
        assert_eq!(k.event(KEY_VOLUME_UP, 1), Action::MicVolume(VOLUME_STEP));
        assert_eq!(k.event(KEY_VOLUME_UP, 2), Action::MicVolume(VOLUME_STEP));
        assert_eq!(k.event(KEY_VOLUME_UP, 0), Action::Consume);
        assert_eq!(k.event(KEY_VOLUME_DOWN, 1), Action::MicVolume(-VOLUME_STEP));
        assert_eq!(k.event(KEY_MUTE, 1), Action::Volume(0));
        assert_eq!(k.event(0x1D, 0), Action::Pass);
        assert_eq!(k.event(KEY_VOLUME_UP, 1), Action::Volume(VOLUME_STEP));
    }
}
