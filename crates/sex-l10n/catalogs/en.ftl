# SexOS system catalogue: English (source).
# status: source
# Names are brands and are never translated: they are terms (-brand) here, and
# docs/LOCALIZATION.md says how other languages show and search them.

-brand = SexOS
-leeloo = Leeloo Multipass
-tatami = Tatami
-spindle = Spindle

## Languages page and the language step

language-title = Language
language-subtitle = Choose the language { -brand } uses for menus, messages and apps.
language-search = Search languages
language-count = { $count ->
    [one] One language
   *[other] { $count } languages
}
language-suggested = Suggested
language-in-use = In use
language-review-note = This translation was drafted by a machine and is being checked by native speakers.
language-applies-now = The change applies right away, without a reboot.
language-formats = Formats
language-formats-subtitle = How dates, times and numbers are written
language-formats-follow = Same as the language
language-sample-date = Date
language-sample-time = Time
language-sample-number = Number
language-keyboards = Keyboards and input
language-keyboard-missing = The { $layout } keyboard is not available yet.
language-input-pinyin = Pinyin input
language-input-zhuyin = Zhuyin (Bopomofo) input
language-input-japanese = Japanese input (romaji and kana)
language-input-hangul = Korean input (2-set)
language-input-vietnamese = Vietnamese input (Telex)
language-rtl = Right-to-left layout
language-spelling = Spelling dictionaries

## Setup assistant

setup-welcome = Welcome to { -brand }
setup-pick-language = Choose your language to begin.
setup-needs-language = Choose a language to continue.
setup-step-language = Language
setup-step-keyboard = Keyboard
setup-step-zone = Time Zone
setup-step-account = Account
setup-step-idle = Screen & Lock
setup-continue = Continue
setup-back = Back
setup-later = Set Up Later
setup-finish = Start Using { -brand }
setup-needs-zone = Choose your time zone to continue.

## Grafting SexOS onto a disk

graft-language = Language of the grafted system
graft-language-same = Same as now ({ $language })

## Shared words

common-ok = OK
common-cancel = Cancel
common-reboot = Reboot

## What each app is (shown under its name; search matches these words too)

app-loom = File manager
app-loom-search = files, folders, finder, explorer
app-spindle = Terminal
app-spindle-search = console, shell, command line
app-tatami = Settings
app-tatami-search = preferences, control panel, system settings
app-kaleidoscope = Web browser
app-kaleidoscope-search = internet, web, browser
app-quil = Code editor
app-quil-search = text editor, programming
app-jot = Notes
app-jot-search = notepad, text
app-qupid = Media player
app-qupid-search = video, music, movies
app-patchwork = App store
app-patchwork-search = apps, software, graft
app-dreamroot = Calendar
app-dreamroot-search = date, events, schedule
app-abacus = Calculator
app-abacus-search = calc, math
app-moan = Music studio
app-moan-search = audio, daw, recording
app-splicy = Video editor
app-splicy-search = film, movie editing
app-polyamour = 3D studio
app-polyamour-search = 3d, modelling, animation
app-assuit = Word processor
app-assuit-search = documents, writer, word
app-spreadeagle = Spreadsheet
app-spreadeagle-search = tables, sheets, excel
app-mirror = Camera
app-mirror-search = photo, webcam
app-vegavis = AI assistant
app-vegavis-search = assistant, chat, ai
app-sexport = Game launcher
app-sexport-search = games, play
app-valentine = Mail
app-valentine-search = mail, email, inbox
app-mesh = System monitor
app-mesh-search = tasks, processes, activity
app-whorl = Recovery console
app-whorl-search = recovery, rescue, tty

## Setup assistant, every step

setup-assistant = Setup Assistant
setup-keyboard-title = Choose Your Keyboard
setup-keyboard-sub = Pick the layout that matches the keys on your keyboard.
setup-layout-us = U.S. English (QWERTY)
setup-zone-title = Choose Your Time Zone
setup-zone-sub = Type a city or region to narrow the list, then pick yours.
setup-zone-search = Search: city or region
setup-zone-none = Nothing matches. Delete some letters to see more zones.
setup-account-title = Create Your Account
setup-account-sub = Your name greets you on the lock screen. A password locks it and protects your files.
setup-name = Your name
setup-name-missing = Your name (still to fill in)
setup-name-placeholder = Shown on the lock screen
setup-password = Password
setup-confirm = Confirm password
setup-password-mismatch = The passwords don’t match. Type it again in Confirm.
setup-password-confirm-needed = Type the same password again in Confirm.
setup-password-confirm-now = Now type it again in Confirm.
setup-password-none = Leave both empty to use { -brand } without a password.
setup-password-match = Passwords match.
setup-phone-title = Sign in with your phone
setup-phone-ready = Scan the code with { -leeloo } on your phone.
setup-phone-soon = { -leeloo } sign-in is coming soon: scan a code with your phone.
setup-phone-later = Add it later in Users & Accounts.
setup-phone-scan = Scan a code with your phone's camera to add its passkey.
setup-phone-optional = Optional: you can add it later in Users & Accounts.
setup-phone-added = Your phone is added. Pick Sign In with Phone on the lock screen.
setup-phone-another = Add another one later in Users & Accounts.
setup-phone-add = Add Phone…
setup-idle-sub = What the computer does when you step away.
setup-idle-short = Dim after 5 minutes, lock after 10, screen off after 15
setup-idle-long = Dim after 10 minutes, lock after 15, screen off after 30
setup-idle-never = Never dim, lock or turn off the screen
setup-done-title = You’re All Set
setup-done-sub = Everything here can be changed later in { -tatami }.
setup-done-language = Language
setup-done-zone = Time zone
setup-done-password = Password
setup-done-password-set = Set
setup-done-password-none = None
setup-done-opening = Opening { -tatami }…
setup-finish-button = Finish
setup-continue-no-password = Continue Without Password
setup-banner-title = Finish setting up { -brand }
setup-banner-sub = Time zone, account and screen lock are still waiting.
setup-banner-button = Continue Setup

## Tatami interface labels (ui-*, the English label as id)
ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Appearance
ui-desktop-widgets = Desktop & Widgets
ui-displays = Displays
ui-sound = Sound
ui-trackpad-mouse = Trackpad & Mouse
ui-keyboard = Keyboard
ui-language-region = Language & Region
ui-languages = Languages
ui-accessibility = Accessibility
ui-lock-screen-power = Lock Screen & Power
ui-users-accounts = Users & Accounts
ui-date-time = Date & Time
ui-privacy-security = Privacy & Security
ui-apps-notifications = Apps & Notifications
ui-storage = Storage
ui-software-update = Software Update
ui-about = About
ui-trackpad = Trackpad
ui-scroll-spaces = Scroll & Spaces
ui-mouse = Mouse
ui-output = Output
ui-display = Display
ui-night-light = Night Light
ui-wallpaper-widgets = Wallpaper & Widgets
ui-hot-corners = Hot Corners
ui-text-input = Text Input
ui-shortcuts = Shortcuts
ui-the-grafted-system-starts-with = The Grafted System Starts With
ui-lock-screen = Lock Screen
ui-energy = Energy
ui-vision = Vision
ui-default-apps = Default Apps
ui-open-at-login = Open at Login
ui-hide-notifications-from = Hide Notifications From
ui-language = Language
ui-menus-messages-and-apps = Menus, messages and apps
ui-formats = Formats
ui-how-dates-times-and-numbers-are-written = How dates, times and numbers are written
ui-keyboard-layout = Keyboard layout
ui-super-ctrl-space-switches-layouts = Super+Ctrl+Space switches layouts
ui-time-zone = Time zone
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Changes apply right away, without a reboot. Translations marked as drafts are being checked by native speakers.
ui-samples = Samples
ui-date = Date
ui-time = Time
ui-number = Number
ui-week-starts-on = Week starts on

## Window arranging (setup Windows step, Tatami Desktop › Windows)
setup-step-windows = Windows
setup-windows-sub = How should windows behave? You can switch any time in { -tatami } or the Super launcher’s Control Hub.
setup-windows-tiling = Tiling
setup-windows-tiling-about = Windows share the screen side by side, like Hyprland. Drag one onto another to swap.
setup-windows-freely = Freely
setup-windows-freely-about = Move and size windows yourself, overlapping, like a Mac or KDE Plasma.
ui-windows = Windows
ui-arrange-windows = Arrange windows
ui-tiling-layout = Tiling layout
ui-also-in-the-super-launcher-s-control-hub = Also in the Super launcher’s Control Hub
ui-how-the-screen-is-shared-between-windows = How the screen is shared between windows
ui-right-click-a-title-bar-and-choose-don-t-tile-to-keep-a-window-floating = Right-click a title bar and choose Don’t Tile to keep a window floating.
