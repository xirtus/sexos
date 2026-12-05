# SexOS system catalogue: Norwegian Bokmål.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Språk
language-subtitle = Velg språket { -brand } bruker i menyer, meldinger og apper.
language-search = Søk etter språk
language-count = { $count ->
    [one] Ett språk
   *[other] { $count } språk
}
language-suggested = Foreslått
language-in-use = I bruk
language-review-note = Denne oversettelsen er laget av en maskin og blir gjennomgått av morsmålsbrukere.
language-applies-now = Endringen gjelder med en gang, uten omstart.
language-formats = Formater
language-formats-subtitle = Hvordan datoer, klokkeslett og tall skrives
language-formats-follow = Samme som språket
language-sample-date = Dato
language-sample-time = Tid
language-sample-number = Tall
language-keyboards = Tastaturer og inndata
language-keyboard-missing = Tastaturet { $layout } er ikke tilgjengelig ennå.
language-input-pinyin = Pinyin-inndata
language-input-zhuyin = Zhuyin-inndata (bopomofo)
language-input-japanese = Japansk inndata (romaji og kana)
language-input-hangul = Koreansk inndata (2-sett)
language-input-vietnamese = Vietnamesisk inndata (Telex)
language-rtl = Layout fra høyre mot venstre
language-spelling = Staveordbøker

## Setup assistant

setup-welcome = Velkommen til { -brand }
setup-pick-language = Velg språket ditt for å begynne.
setup-needs-language = Velg et språk for å fortsette.
setup-step-language = Språk
setup-step-keyboard = Tastatur
setup-step-zone = Tidssone
setup-step-account = Konto
setup-step-idle = Skjerm og lås
setup-continue = Fortsett
setup-back = Tilbake
setup-later = Konfigurer senere
setup-finish = Begynn å bruke { -brand }
setup-needs-zone = Velg tidssonen din for å fortsette.

## Grafting SexOS onto a disk

graft-language = Språk for det podede systemet
graft-language-same = Samme som nå ({ $language })

## Shared words

common-ok = OK
common-cancel = Avbryt
common-reboot = Start på nytt

## What each app is (shown under its name; search matches these words too)

app-loom = Filbehandler
app-loom-search = filer, mapper, utforsker
app-spindle = Terminal
app-spindle-search = konsoll, skall, kommandolinje
app-tatami = Innstillinger
app-tatami-search = systeminnstillinger, kontrollpanel
app-kaleidoscope = Nettleser
app-kaleidoscope-search = internett, nett, surfe
app-quil = Koderedigerer
app-quil-search = tekstredigerer, programmering
app-jot = Notater
app-jot-search = notatblokk, tekst
app-qupid = Mediespiller
app-qupid-search = video, musikk, film
app-patchwork = Appbutikk
app-patchwork-search = apper, programmer, pode
app-dreamroot = Kalender
app-dreamroot-search = dato, hendelser, avtaler
app-abacus = Kalkulator
app-abacus-search = regne, matte
app-moan = Musikkstudio
app-moan-search = lyd, opptak
app-splicy = Videoredigering
app-splicy-search = film, klipping
app-polyamour = 3D-studio
app-polyamour-search = 3d, modellering, animasjon
app-assuit = Tekstbehandler
app-assuit-search = dokumenter, skrive
app-spreadeagle = Regneark
app-spreadeagle-search = tabeller, ark
app-mirror = Kamera
app-mirror-search = bilde, webkamera
app-vegavis = KI-assistent
app-vegavis-search = assistent, chat, ki, ai
app-sexport = Spillstarter
app-sexport-search = spill, spille
app-mesh = Systemovervåking
app-mesh-search = oppgaver, prosesser, aktivitet
app-whorl = Gjenopprettingskonsoll
app-whorl-search = gjenoppretting, redning

## Setup assistant, every step

setup-assistant = Oppsettassistent
setup-keyboard-title = Velg tastatur
setup-keyboard-sub = Velg layouten som stemmer med tastene på tastaturet ditt.
setup-layout-us = Engelsk (USA, QWERTY)
setup-zone-title = Velg tidssone
setup-zone-sub = Skriv en by eller region for å korte ned listen, og velg så din.
setup-zone-search = Søk: by eller region
setup-zone-none = Ingen treff. Slett noen bokstaver for å se flere soner.
setup-account-title = Opprett kontoen din
setup-account-sub = Navnet ditt hilser deg på låseskjermen. Et passord låser den og beskytter filene dine.
setup-name = Navnet ditt
setup-name-missing = Navnet ditt (mangler ennå)
setup-name-placeholder = Vises på låseskjermen
setup-password = Passord
setup-confirm = Bekreft passord
setup-password-mismatch = Passordene er ikke like. Skriv det på nytt i Bekreft.
setup-password-confirm-needed = Skriv det samme passordet en gang til i Bekreft.
setup-password-confirm-now = Skriv det nå en gang til i Bekreft.
setup-password-none = La begge stå tomme for å bruke { -brand } uten passord.
setup-password-match = Passordene er like.
setup-phone-title = Logg på med telefonen
setup-phone-ready = Skann koden med { -leeloo } på telefonen.
setup-phone-soon = Pålogging med { -leeloo } kommer snart: skann en kode med telefonen.
setup-phone-later = Legg den til senere i Brukere og kontoer.
setup-phone-scan = Skann en kode med telefonkameraet for å legge til passnøkkelen.
setup-phone-optional = Valgfritt: du kan legge den til senere i Brukere og kontoer.
setup-phone-added = Telefonen er lagt til. Velg Logg på med telefon på låseskjermen.
setup-phone-another = Legg til en til senere i Brukere og kontoer.
setup-phone-add = Legg til telefon…
setup-idle-sub = Hva datamaskinen gjør når du går fra den.
setup-idle-short = Demp etter 5 minutter, lås etter 10, slå av skjermen etter 15
setup-idle-long = Demp etter 10 minutter, lås etter 15, slå av skjermen etter 30
setup-idle-never = Aldri demp, lås eller slå av skjermen
setup-done-title = Alt er klart
setup-done-sub = Alt her kan endres senere i { -tatami }.
setup-done-language = Språk
setup-done-zone = Tidssone
setup-done-password = Passord
setup-done-password-set = Angitt
setup-done-password-none = Ingen
setup-done-opening = Åpner { -tatami }…
setup-finish-button = Fullfør
setup-continue-no-password = Fortsett uten passord
setup-banner-title = Fullfør oppsettet av { -brand }
setup-banner-sub = Tidssone, konto og skjermlås gjenstår.
setup-banner-button = Fortsett oppsettet

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Utseende
ui-desktop-widgets = Skrivebord og widgeter
ui-displays = Skjermer
ui-sound = Lyd
ui-trackpad-mouse = Styreflate og mus
ui-keyboard = Tastatur
ui-language-region = Språk og område
ui-accessibility = Tilgjengelighet
ui-lock-screen-power = Låseskjerm og strøm
ui-users-accounts = Brukere og kontoer
ui-date-time = Dato og tid
ui-privacy-security = Personvern og sikkerhet
ui-apps-notifications = Apper og varsler
ui-storage = Lagring
ui-software-update = Programvareoppdatering
ui-about = Om
ui-trackpad = Styreflate
ui-scroll-spaces = Rulling og spaces
ui-mouse = Mus
ui-output = Utgang
ui-display = Skjerm
ui-night-light = Nattlys
ui-wallpaper-widgets = Bakgrunn og widgeter
ui-hot-corners = Aktive hjørner
ui-text-input = Tekstinndata
ui-shortcuts = Snarveier
ui-the-grafted-system-starts-with = Det podede systemet starter med
ui-lock-screen = Låseskjerm
ui-energy = Energi
ui-vision = Syn
ui-default-apps = Standardapper
ui-open-at-login = Åpne ved pålogging
ui-hide-notifications-from = Skjul varsler fra
ui-language = Språk
ui-menus-messages-and-apps = Menyer, meldinger og apper
ui-formats = Formater
ui-how-dates-times-and-numbers-are-written = Hvordan datoer, klokkeslett og tall skrives
ui-keyboard-layout = Tastaturlayout
ui-super-ctrl-space-switches-layouts = Super+Ctrl+mellomrom bytter layout
ui-time-zone = Tidssone
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Endringer gjelder med en gang, uten omstart. Oversettelser som er merket som utkast, blir gjennomgått av morsmålsbrukere.
ui-samples = Eksempler
ui-date = Dato
ui-time = Tid
ui-number = Tall
ui-week-starts-on = Uken starter på
