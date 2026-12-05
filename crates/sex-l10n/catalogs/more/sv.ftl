# SexOS system catalogue: Swedish.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Språk
language-subtitle = Välj vilket språk { -brand } använder i menyer, meddelanden och appar.
language-search = Sök språk
language-count = { $count ->
    [one] Ett språk
   *[other] { $count } språk
}
language-suggested = Föreslaget
language-in-use = Används
language-review-note = Den här översättningen är gjord av en maskin och granskas av modersmålstalare.
language-applies-now = Ändringen gäller direkt, utan omstart.
language-formats = Format
language-formats-subtitle = Hur datum, tider och tal skrivs
language-formats-follow = Samma som språket
language-sample-date = Datum
language-sample-time = Tid
language-sample-number = Tal
language-keyboards = Tangentbord och inmatning
language-keyboard-missing = Tangentbordet { $layout } är inte tillgängligt än.
language-input-pinyin = Pinyin-inmatning
language-input-zhuyin = Zhuyin-inmatning (bopomofo)
language-input-japanese = Japansk inmatning (romaji och kana)
language-input-hangul = Koreansk inmatning (2-set)
language-input-vietnamese = Vietnamesisk inmatning (Telex)
language-rtl = Layout från höger till vänster
language-spelling = Stavningsordlistor

## Setup assistant

setup-welcome = Välkommen till { -brand }
setup-pick-language = Börja med att välja språk.
setup-needs-language = Välj ett språk för att fortsätta.
setup-step-language = Språk
setup-step-keyboard = Tangentbord
setup-step-zone = Tidszon
setup-step-account = Konto
setup-step-idle = Skärm och lås
setup-continue = Fortsätt
setup-back = Tillbaka
setup-later = Ställ in senare
setup-finish = Börja använda { -brand }
setup-needs-zone = Välj din tidszon för att fortsätta.

## Grafting SexOS onto a disk

graft-language = Språk för det ympade systemet
graft-language-same = Samma som nu ({ $language })

## Shared words

common-ok = OK
common-cancel = Avbryt
common-reboot = Starta om

## What each app is (shown under its name; search matches these words too)

app-loom = Filhanterare
app-loom-search = filer, mappar, utforskaren
app-spindle = Terminal
app-spindle-search = konsol, skal, kommandorad
app-tatami = Inställningar
app-tatami-search = systeminställningar, kontrollpanel
app-kaleidoscope = Webbläsare
app-kaleidoscope-search = internet, webb, surfa
app-quil = Kodredigerare
app-quil-search = textredigerare, programmering
app-jot = Anteckningar
app-jot-search = anteckningsblock, text
app-qupid = Mediaspelare
app-qupid-search = video, musik, film
app-patchwork = Appbutik
app-patchwork-search = appar, program, ympa
app-dreamroot = Kalender
app-dreamroot-search = datum, händelser, schema
app-abacus = Kalkylator
app-abacus-search = miniräknare, matte
app-moan = Musikstudio
app-moan-search = ljud, inspelning
app-splicy = Videoredigerare
app-splicy-search = film, klippning
app-polyamour = 3D-studio
app-polyamour-search = 3d, modellering, animering
app-assuit = Ordbehandlare
app-assuit-search = dokument, skriva
app-spreadeagle = Kalkylark
app-spreadeagle-search = tabeller, kalkylblad
app-mirror = Kamera
app-mirror-search = foto, webbkamera
app-vegavis = AI-assistent
app-vegavis-search = assistent, chatt, ai
app-sexport = Spelstartare
app-sexport-search = spel, spela
app-mesh = Systemövervakare
app-mesh-search = aktiviteter, processer
app-whorl = Återställningskonsol
app-whorl-search = återställning, räddning

## Setup assistant, every step

setup-assistant = Inställningsassistent
setup-keyboard-title = Välj tangentbord
setup-keyboard-sub = Välj den layout som stämmer med tangenterna på ditt tangentbord.
setup-layout-us = Engelska (USA, QWERTY)
setup-zone-title = Välj tidszon
setup-zone-sub = Skriv en stad eller region för att korta listan och välj sedan din.
setup-zone-search = Sök: stad eller region
setup-zone-none = Inga träffar. Radera några bokstäver för att se fler zoner.
setup-account-title = Skapa ditt konto
setup-account-sub = Ditt namn hälsar dig på låsskärmen. Ett lösenord låser den och skyddar dina filer.
setup-name = Ditt namn
setup-name-missing = Ditt namn (inte ifyllt än)
setup-name-placeholder = Visas på låsskärmen
setup-password = Lösenord
setup-confirm = Bekräfta lösenord
setup-password-mismatch = Lösenorden stämmer inte överens. Skriv det igen i Bekräfta.
setup-password-confirm-needed = Skriv samma lösenord en gång till i Bekräfta.
setup-password-confirm-now = Skriv det nu en gång till i Bekräfta.
setup-password-none = Lämna båda tomma för att använda { -brand } utan lösenord.
setup-password-match = Lösenorden stämmer överens.
setup-phone-title = Logga in med telefonen
setup-phone-ready = Skanna koden med { -leeloo } på telefonen.
setup-phone-soon = Inloggning med { -leeloo } kommer snart: skanna en kod med telefonen.
setup-phone-later = Lägg till den senare i Användare och konton.
setup-phone-scan = Skanna en kod med telefonens kamera för att lägga till dess lösennyckel.
setup-phone-optional = Valfritt: du kan lägga till den senare i Användare och konton.
setup-phone-added = Telefonen är tillagd. Välj Logga in med telefon på låsskärmen.
setup-phone-another = Lägg till en till senare i Användare och konton.
setup-phone-add = Lägg till telefon…
setup-idle-sub = Vad datorn gör när du går därifrån.
setup-idle-short = Tona ned efter 5 minuter, lås efter 10, släck skärmen efter 15
setup-idle-long = Tona ned efter 10 minuter, lås efter 15, släck skärmen efter 30
setup-idle-never = Tona aldrig ned, lås eller släck skärmen
setup-done-title = Allt är klart
setup-done-sub = Allt här kan ändras senare i { -tatami }.
setup-done-language = Språk
setup-done-zone = Tidszon
setup-done-password = Lösenord
setup-done-password-set = Inställt
setup-done-password-none = Inget
setup-done-opening = Öppnar { -tatami }…
setup-finish-button = Slutför
setup-continue-no-password = Fortsätt utan lösenord
setup-banner-title = Slutför inställningen av { -brand }
setup-banner-sub = Tidszon, konto och skärmlås återstår.
setup-banner-button = Fortsätt inställningen

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Utseende
ui-desktop-widgets = Skrivbord och widgetar
ui-displays = Bildskärmar
ui-sound = Ljud
ui-trackpad-mouse = Styrplatta och mus
ui-keyboard = Tangentbord
ui-language-region = Språk och region
ui-accessibility = Hjälpmedel
ui-lock-screen-power = Låsskärm och ström
ui-users-accounts = Användare och konton
ui-date-time = Datum och tid
ui-privacy-security = Integritet och säkerhet
ui-apps-notifications = Appar och notiser
ui-storage = Lagring
ui-software-update = Programuppdatering
ui-about = Om
ui-trackpad = Styrplatta
ui-scroll-spaces = Rullning och spaces
ui-mouse = Mus
ui-output = Utgång
ui-display = Bildskärm
ui-night-light = Nattljus
ui-wallpaper-widgets = Bakgrund och widgetar
ui-hot-corners = Aktiva hörn
ui-text-input = Textinmatning
ui-shortcuts = Kortkommandon
ui-the-grafted-system-starts-with = Det ympade systemet startar med
ui-lock-screen = Låsskärm
ui-energy = Energi
ui-vision = Syn
ui-default-apps = Förvalda appar
ui-open-at-login = Öppna vid inloggning
ui-hide-notifications-from = Göm notiser från
ui-language = Språk
ui-menus-messages-and-apps = Menyer, meddelanden och appar
ui-formats = Format
ui-how-dates-times-and-numbers-are-written = Hur datum, tider och tal skrivs
ui-keyboard-layout = Tangentbordslayout
ui-super-ctrl-space-switches-layouts = Super+Ctrl+mellanslag byter layout
ui-time-zone = Tidszon
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Ändringar gäller direkt, utan omstart. Översättningar som är märkta som utkast granskas av modersmålstalare.
ui-samples = Exempel
ui-date = Datum
ui-time = Tid
ui-number = Tal
ui-week-starts-on = Veckan börjar på
