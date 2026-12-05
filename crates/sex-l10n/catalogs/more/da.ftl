# SexOS system catalogue: Danish.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Sprog
language-subtitle = Vælg det sprog, { -brand } bruger til menuer, meddelelser og apps.
language-search = Søg efter sprog
language-count = { $count ->
    [one] Ét sprog
   *[other] { $count } sprog
}
language-suggested = Foreslået
language-in-use = I brug
language-review-note = Denne oversættelse er lavet af en maskine og bliver gennemgået af modersmålstalende.
language-applies-now = Ændringen gælder med det samme, uden genstart.
language-formats = Formater
language-formats-subtitle = Hvordan datoer, klokkeslæt og tal skrives
language-formats-follow = Samme som sproget
language-sample-date = Dato
language-sample-time = Tid
language-sample-number = Tal
language-keyboards = Tastaturer og indtastning
language-keyboard-missing = Tastaturet { $layout } er ikke tilgængeligt endnu.
language-input-pinyin = Pinyin-indtastning
language-input-zhuyin = Zhuyin-indtastning (bopomofo)
language-input-japanese = Japansk indtastning (romaji og kana)
language-input-hangul = Koreansk indtastning (2-sæt)
language-input-vietnamese = Vietnamesisk indtastning (Telex)
language-rtl = Layout fra højre mod venstre
language-spelling = Staveordbøger

## Setup assistant

setup-welcome = Velkommen til { -brand }
setup-pick-language = Vælg dit sprog for at begynde.
setup-needs-language = Vælg et sprog for at fortsætte.
setup-step-language = Sprog
setup-step-keyboard = Tastatur
setup-step-zone = Tidszone
setup-step-account = Konto
setup-step-idle = Skærm og lås
setup-continue = Fortsæt
setup-back = Tilbage
setup-later = Indstil senere
setup-finish = Begynd at bruge { -brand }
setup-needs-zone = Vælg din tidszone for at fortsætte.

## Grafting SexOS onto a disk

graft-language = Sprog på det podede system
graft-language-same = Samme som nu ({ $language })

## Shared words

common-ok = OK
common-cancel = Annuller
common-reboot = Genstart

## What each app is (shown under its name; search matches these words too)

app-loom = Filhåndtering
app-loom-search = filer, mapper, stifinder
app-spindle = Terminal
app-spindle-search = konsol, skal, kommandolinje
app-tatami = Indstillinger
app-tatami-search = systemindstillinger, kontrolpanel
app-kaleidoscope = Webbrowser
app-kaleidoscope-search = internet, web, browser
app-quil = Kodeeditor
app-quil-search = teksteditor, programmering
app-jot = Noter
app-jot-search = notesblok, tekst
app-qupid = Medieafspiller
app-qupid-search = video, musik, film
app-patchwork = Appbutik
app-patchwork-search = apps, programmer, pode
app-dreamroot = Kalender
app-dreamroot-search = dato, begivenheder, aftaler
app-abacus = Lommeregner
app-abacus-search = regne, matematik
app-moan = Musikstudie
app-moan-search = lyd, optagelse
app-splicy = Videoredigering
app-splicy-search = film, klipning
app-polyamour = 3D-studie
app-polyamour-search = 3d, modellering, animation
app-assuit = Tekstbehandling
app-assuit-search = dokumenter, skrive
app-spreadeagle = Regneark
app-spreadeagle-search = tabeller, ark
app-mirror = Kamera
app-mirror-search = foto, webcam
app-vegavis = AI-assistent
app-vegavis-search = assistent, chat, ai
app-sexport = Spilstarter
app-sexport-search = spil, spille
app-mesh = Systemovervågning
app-mesh-search = opgaver, processer, aktivitet
app-whorl = Gendannelseskonsol
app-whorl-search = gendannelse, redning

## Setup assistant, every step

setup-assistant = Indstillingsassistent
setup-keyboard-title = Vælg dit tastatur
setup-keyboard-sub = Vælg det layout, der passer til tasterne på dit tastatur.
setup-layout-us = Engelsk (USA, QWERTY)
setup-zone-title = Vælg din tidszone
setup-zone-sub = Skriv en by eller et område for at indsnævre listen, og vælg så din.
setup-zone-search = Søg: by eller område
setup-zone-none = Ingen resultater. Slet nogle bogstaver for at se flere zoner.
setup-account-title = Opret din konto
setup-account-sub = Dit navn byder dig velkommen på låseskærmen. En adgangskode låser den og beskytter dine filer.
setup-name = Dit navn
setup-name-missing = Dit navn (mangler stadig)
setup-name-placeholder = Vises på låseskærmen
setup-password = Adgangskode
setup-confirm = Bekræft adgangskode
setup-password-mismatch = Adgangskoderne er ikke ens. Skriv den igen i Bekræft.
setup-password-confirm-needed = Skriv den samme adgangskode igen i Bekræft.
setup-password-confirm-now = Skriv den nu igen i Bekræft.
setup-password-none = Lad begge stå tomme for at bruge { -brand } uden adgangskode.
setup-password-match = Adgangskoderne er ens.
setup-phone-title = Log ind med din telefon
setup-phone-ready = Scan koden med { -leeloo } på din telefon.
setup-phone-soon = Login med { -leeloo } kommer snart: scan en kode med din telefon.
setup-phone-later = Tilføj den senere i Brugere og konti.
setup-phone-scan = Scan en kode med telefonens kamera for at tilføje dens adgangsnøgle.
setup-phone-optional = Valgfrit: du kan tilføje den senere i Brugere og konti.
setup-phone-added = Din telefon er tilføjet. Vælg Log ind med telefon på låseskærmen.
setup-phone-another = Tilføj en mere senere i Brugere og konti.
setup-phone-add = Tilføj telefon…
setup-idle-sub = Hvad computeren gør, når du går fra den.
setup-idle-short = Dæmp efter 5 minutter, lås efter 10, sluk skærmen efter 15
setup-idle-long = Dæmp efter 10 minutter, lås efter 15, sluk skærmen efter 30
setup-idle-never = Dæmp, lås eller sluk aldrig skærmen
setup-done-title = Du er klar
setup-done-sub = Alt her kan ændres senere i { -tatami }.
setup-done-language = Sprog
setup-done-zone = Tidszone
setup-done-password = Adgangskode
setup-done-password-set = Indstillet
setup-done-password-none = Ingen
setup-done-opening = Åbner { -tatami }…
setup-finish-button = Færdig
setup-continue-no-password = Fortsæt uden adgangskode
setup-banner-title = Gør indstillingen af { -brand } færdig
setup-banner-sub = Tidszone, konto og skærmlås mangler stadig.
setup-banner-button = Fortsæt indstillingen

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Udseende
ui-desktop-widgets = Skrivebord og widgets
ui-displays = Skærme
ui-sound = Lyd
ui-trackpad-mouse = Pegefelt og mus
ui-keyboard = Tastatur
ui-language-region = Sprog og område
ui-accessibility = Tilgængelighed
ui-lock-screen-power = Låseskærm og strøm
ui-users-accounts = Brugere og konti
ui-date-time = Dato og tid
ui-privacy-security = Anonymitet og sikkerhed
ui-apps-notifications = Apps og notifikationer
ui-storage = Lagring
ui-software-update = Softwareopdatering
ui-about = Om
ui-trackpad = Pegefelt
ui-scroll-spaces = Rulning og spaces
ui-mouse = Mus
ui-output = Udgang
ui-display = Skærm
ui-night-light = Nattelys
ui-wallpaper-widgets = Baggrund og widgets
ui-hot-corners = Aktive hjørner
ui-text-input = Tekstindtastning
ui-shortcuts = Genveje
ui-the-grafted-system-starts-with = Det podede system starter med
ui-lock-screen = Låseskærm
ui-energy = Energi
ui-vision = Syn
ui-default-apps = Standardapps
ui-open-at-login = Åbn ved login
ui-hide-notifications-from = Skjul notifikationer fra
ui-language = Sprog
ui-menus-messages-and-apps = Menuer, meddelelser og apps
ui-formats = Formater
ui-how-dates-times-and-numbers-are-written = Hvordan datoer, klokkeslæt og tal skrives
ui-keyboard-layout = Tastaturlayout
ui-super-ctrl-space-switches-layouts = Super+Ctrl+mellemrum skifter layout
ui-time-zone = Tidszone
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Ændringer gælder med det samme, uden genstart. Oversættelser, der er markeret som kladder, bliver gennemgået af modersmålstalende.
ui-samples = Eksempler
ui-date = Dato
ui-time = Tid
ui-number = Tal
ui-week-starts-on = Ugen starter
