# 2026-11-29 Tatami rebuilt as a modern settings app; real trackpad and mouse settings

Why: on the x17 Tatami opened as a keyboard-only first-start screen, and its
Trackpad, text prediction, tiling, corner radius, tab bar, hotkey profile and Wi-Fi
radio switches only changed local state: nothing was saved or applied.

What changed:
- Tatami (`apps/settings`): 16 panes in a macOS-style sidebar (Wi-Fi, Bluetooth,
  Appearance, Desktop & Widgets, Displays, Sound, Trackpad & Mouse, Keyboard,
  Accessibility, Lock Screen & Power, Date & Time, Privacy & Security, Apps &
  Notifications, Storage, Software Update, About). Grouped panes are declared in
  `panes.rs`: each row is one `sex-config` key with a switch, a draggable slider
  (saved on release), a segmented picker or a pop-up menu (wheel scrolls long lists).
  Every fake control is gone. First-start setup is clickable (rows, Back, Continue,
  Skip setup) as well as keyboard driven. Host tests now build (`cargo test -p settings`,
  in CI) and `TATAMI_SNAP_DIR=dir` dumps every pane as PPM.
- sex-config keys 54-60 `pointer.*` (trackpad speed, acceleration, scroll speed,
  natural scrolling, tap to click, gestures, mouse speed); speeds are tenths of the
  shipped defaults, so defaults change nothing.
- Shell `config_watch` sends them to Input (`sex_pdx::pointer_settings`,
  `OP_POINTER_SETTINGS` 0x50F5 on `SLOT_SHELL_INPUT_READY`, no reply) after the first
  settings walk and on every change. Input takes it from the Shell's pd only, retunes
  the live recognizer (`gesture::Config::tuned`) and scales relative USB mouse motion
  (`MouseGain`). Log lines: `[shell.pointer.settings]`, `[sexinput.touchpad.tune]`,
  `[sexinput.pointer.settings]`.

Not done: battery and power-profile controls (Tatami has no SENSE/PROFILE grant),
Bluetooth device list in Tatami (pairing stays in the SilkBar menu). If Input
restarts it keeps defaults until the next pointer setting changes.

Follow-up (x17 test 44): the first-start setup screen is gone. The first time Tatami
opens (`setup.done` off) it sets America/Chicago when no zone was chosen, turns
`setup.done` on, logs `[settings.setup] step=auto zone=N ok=1` and opens on its panes.
The QEMU gates' `first_start` helpers wait for that line; the weather gate steps the
zone to Europe/Berlin through Tatami's search, the persist gate expects America/Denver
one step on from Chicago.

## Follow-up 2 (Andreas: don't auto-set; a GUI process that highlights what's left)
- The auto-set of America/Chicago is gone. Tatami's first window is a setup
  assistant: side rail (Welcome, Time Zone, Account, Screen & Lock) with check
  marks, the current step's missing input highlighted, Back/Continue, and
  "Set Up Later". The zone list starts on America/Chicago marked "Suggested",
  saved only on Continue.
- Account: password + confirm (mismatch/missing confirm glows red, Continue
  stays), and a "Sign in with your phone" card: the Leeloo Multipass hook
  (`setup::SignIn`, `multipass_ready()`); Leeloo owns the Accounts page.
- New key `setup.later` (id 61): "Set Up Later" sets it; Tatami shows a "Finish
  setting up SexOS" banner whose button reopens the assistant; finishing clears it.
- Gates: step name Password -> Account; persist gate expects zone 23 Denver
  (one step on from the confirmed Chicago).
