# SexOS system catalogue: Dutch.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Taal
language-subtitle = Kies de taal die { -brand } gebruikt voor menu’s, meldingen en apps.
language-search = Zoek talen
language-count = { $count ->
    [one] Eén taal
   *[other] { $count } talen
}
language-suggested = Voorgesteld
language-in-use = In gebruik
language-review-note = Deze vertaling is door een machine opgesteld en wordt nagekeken door moedertaalsprekers.
language-applies-now = De wijziging gaat meteen in, zonder herstart.
language-formats = Notaties
language-formats-subtitle = Hoe datums, tijden en getallen worden geschreven
language-formats-follow = Zelfde als de taal
language-sample-date = Datum
language-sample-time = Tijd
language-sample-number = Getal
language-keyboards = Toetsenborden en invoer
language-keyboard-missing = Het toetsenbord { $layout } is nog niet beschikbaar.
language-input-pinyin = Pinyin-invoer
language-input-zhuyin = Zhuyin-invoer (Bopomofo)
language-input-japanese = Japanse invoer (romaji en kana)
language-input-hangul = Koreaanse invoer (2-set)
language-input-vietnamese = Vietnamese invoer (Telex)
language-rtl = Indeling van rechts naar links
language-spelling = Spellingwoordenboeken

## Setup assistant

setup-welcome = Welkom bij { -brand }
setup-pick-language = Kies eerst je taal.
setup-needs-language = Kies een taal om door te gaan.
setup-step-language = Taal
setup-step-keyboard = Toetsenbord
setup-step-zone = Tijdzone
setup-step-account = Account
setup-step-idle = Scherm en vergrendeling
setup-continue = Ga door
setup-back = Terug
setup-later = Later instellen
setup-finish = Aan de slag met { -brand }
setup-needs-zone = Kies je tijdzone om door te gaan.

## Grafting SexOS onto a disk

graft-language = Taal van het geënte systeem
graft-language-same = Zelfde als nu ({ $language })

## Shared words

common-ok = OK
common-cancel = Annuleer
common-reboot = Herstart

## What each app is (shown under its name; search matches these words too)

app-loom = Bestandsbeheer
app-loom-search = bestanden, mappen, verkenner
app-spindle = Terminal
app-spindle-search = console, shell, opdrachtregel
app-tatami = Instellingen
app-tatami-search = voorkeuren, configuratiescherm, systeeminstellingen
app-kaleidoscope = Webbrowser
app-kaleidoscope-search = internet, web, browser
app-quil = Code-editor
app-quil-search = teksteditor, programmeren
app-jot = Notities
app-jot-search = kladblok, tekst
app-qupid = Mediaspeler
app-qupid-search = video, muziek, films
app-patchwork = Appwinkel
app-patchwork-search = apps, software, enten
app-dreamroot = Agenda
app-dreamroot-search = kalender, datum, afspraken
app-abacus = Rekenmachine
app-abacus-search = rekenen, wiskunde
app-moan = Muziekstudio
app-moan-search = audio, opnemen
app-splicy = Videobewerker
app-splicy-search = film, montage
app-polyamour = 3D-studio
app-polyamour-search = 3d, modelleren, animatie
app-assuit = Tekstverwerker
app-assuit-search = documenten, schrijven
app-spreadeagle = Spreadsheet
app-spreadeagle-search = rekenblad, tabellen
app-mirror = Camera
app-mirror-search = foto, webcam
app-vegavis = AI-assistent
app-vegavis-search = assistent, chat, ai, ki
app-sexport = Gamestarter
app-sexport-search = spellen, games, spelen
app-mesh = Systeemmonitor
app-mesh-search = taken, processen, activiteit
app-whorl = Herstelconsole
app-whorl-search = herstel, redding

## Setup assistant, every step

setup-assistant = Configuratie-assistent
setup-keyboard-title = Kies je toetsenbord
setup-keyboard-sub = Kies de indeling die past bij de toetsen op je toetsenbord.
setup-layout-us = Engels (VS, QWERTY)
setup-zone-title = Kies je tijdzone
setup-zone-sub = Typ een stad of regio om de lijst in te korten en kies dan de jouwe.
setup-zone-search = Zoek: stad of regio
setup-zone-none = Niets gevonden. Wis een paar letters om meer zones te zien.
setup-account-title = Maak je account aan
setup-account-sub = Je naam begroet je op het vergrendelscherm. Een wachtwoord vergrendelt het en beschermt je bestanden.
setup-name = Je naam
setup-name-missing = Je naam (nog in te vullen)
setup-name-placeholder = Staat op het vergrendelscherm
setup-password = Wachtwoord
setup-confirm = Bevestig wachtwoord
setup-password-mismatch = De wachtwoorden komen niet overeen. Typ het opnieuw bij Bevestig.
setup-password-confirm-needed = Typ hetzelfde wachtwoord nog een keer bij Bevestig.
setup-password-confirm-now = Typ het nu nog een keer bij Bevestig.
setup-password-none = Laat beide leeg om { -brand } zonder wachtwoord te gebruiken.
setup-password-match = De wachtwoorden komen overeen.
setup-phone-title = Log in met je telefoon
setup-phone-ready = Scan de code met { -leeloo } op je telefoon.
setup-phone-soon = Inloggen met { -leeloo } komt binnenkort: scan een code met je telefoon.
setup-phone-later = Voeg het later toe in Gebruikers en accounts.
setup-phone-scan = Scan een code met de camera van je telefoon om de passkey ervan toe te voegen.
setup-phone-optional = Optioneel: je kunt het later toevoegen in Gebruikers en accounts.
setup-phone-added = Je telefoon is toegevoegd. Kies Log in met telefoon op het vergrendelscherm.
setup-phone-another = Voeg later nog een toe in Gebruikers en accounts.
setup-phone-add = Voeg telefoon toe…
setup-idle-sub = Wat de computer doet als je even weg bent.
setup-idle-short = Dimmen na 5 minuten, vergrendelen na 10, scherm uit na 15
setup-idle-long = Dimmen na 10 minuten, vergrendelen na 15, scherm uit na 30
setup-idle-never = Het scherm nooit dimmen, vergrendelen of uitzetten
setup-done-title = Je bent er klaar voor
setup-done-sub = Alles hier kun je later wijzigen in { -tatami }.
setup-done-language = Taal
setup-done-zone = Tijdzone
setup-done-password = Wachtwoord
setup-done-password-set = Ingesteld
setup-done-password-none = Geen
setup-done-opening = { -tatami } wordt geopend…
setup-finish-button = Voltooi
setup-continue-no-password = Ga door zonder wachtwoord
setup-banner-title = Rond de configuratie van { -brand } af
setup-banner-sub = Tijdzone, account en schermvergrendeling wachten nog.
setup-banner-button = Ga door met configuratie

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wifi
ui-bluetooth = Bluetooth
ui-appearance = Weergave
ui-desktop-widgets = Bureaublad en widgets
ui-displays = Beeldschermen
ui-sound = Geluid
ui-trackpad-mouse = Trackpad en muis
ui-keyboard = Toetsenbord
ui-language-region = Taal en regio
ui-accessibility = Toegankelijkheid
ui-lock-screen-power = Vergrendelscherm en energie
ui-users-accounts = Gebruikers en accounts
ui-date-time = Datum en tijd
ui-privacy-security = Privacy en beveiliging
ui-apps-notifications = Apps en meldingen
ui-storage = Opslag
ui-software-update = Software-update
ui-about = Info
ui-trackpad = Trackpad
ui-scroll-spaces = Scrollen en spaces
ui-mouse = Muis
ui-output = Uitvoer
ui-display = Beeldscherm
ui-night-light = Nachtlicht
ui-wallpaper-widgets = Achtergrond en widgets
ui-hot-corners = Interactieve hoeken
ui-text-input = Tekstinvoer
ui-shortcuts = Sneltoetsen
ui-the-grafted-system-starts-with = Het geënte systeem begint met
ui-lock-screen = Vergrendelscherm
ui-energy = Energie
ui-vision = Zicht
ui-default-apps = Standaardapps
ui-open-at-login = Open bij inloggen
ui-hide-notifications-from = Verberg meldingen van
ui-language = Taal
ui-menus-messages-and-apps = Menu’s, meldingen en apps
ui-formats = Notaties
ui-how-dates-times-and-numbers-are-written = Hoe datums, tijden en getallen worden geschreven
ui-keyboard-layout = Toetsenbordindeling
ui-super-ctrl-space-switches-layouts = Super+Ctrl+spatie wisselt van indeling
ui-time-zone = Tijdzone
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Wijzigingen gaan meteen in, zonder herstart. Vertalingen die als concept zijn gemarkeerd, worden nagekeken door moedertaalsprekers.
ui-samples = Voorbeelden
ui-date = Datum
ui-time = Tijd
ui-number = Getal
ui-week-starts-on = Week begint op
