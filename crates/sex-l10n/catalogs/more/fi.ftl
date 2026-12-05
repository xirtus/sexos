# SexOS system catalogue: Finnish.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Kieli
language-subtitle = Valitse kieli, jota { -brand } käyttää valikoissa, viesteissä ja sovelluksissa.
language-search = Etsi kieliä
language-count = { $count ->
    [one] Yksi kieli
   *[other] { $count } kieltä
}
language-suggested = Ehdotettu
language-in-use = Käytössä
language-review-note = Tämän käännöksen on laatinut kone, ja äidinkieliset puhujat tarkistavat sitä.
language-applies-now = Muutos tulee voimaan heti, ilman uudelleenkäynnistystä.
language-formats = Muotoilut
language-formats-subtitle = Miten päivämäärät, kellonajat ja luvut kirjoitetaan
language-formats-follow = Sama kuin kieli
language-sample-date = Päivämäärä
language-sample-time = Aika
language-sample-number = Luku
language-keyboards = Näppäimistöt ja syöttö
language-keyboard-missing = Näppäimistö { $layout } ei ole vielä saatavilla.
language-input-pinyin = Pinyin-syöttö
language-input-zhuyin = Zhuyin-syöttö (bopomofo)
language-input-japanese = Japanin syöttö (romaji ja kana)
language-input-hangul = Korean syöttö (2-set)
language-input-vietnamese = Vietnamin syöttö (Telex)
language-rtl = Asettelu oikealta vasemmalle
language-spelling = Oikolukusanastot

## Setup assistant

setup-welcome = Tervetuloa käyttämään { -brand }-järjestelmää
setup-pick-language = Aloita valitsemalla kieli.
setup-needs-language = Valitse kieli, jotta voit jatkaa.
setup-step-language = Kieli
setup-step-keyboard = Näppäimistö
setup-step-zone = Aikavyöhyke
setup-step-account = Tili
setup-step-idle = Näyttö ja lukitus
setup-continue = Jatka
setup-back = Takaisin
setup-later = Määritä myöhemmin
setup-finish = Aloita { -brand }-järjestelmän käyttö
setup-needs-zone = Valitse aikavyöhyke, jotta voit jatkaa.

## Grafting SexOS onto a disk

graft-language = Vartetun järjestelmän kieli
graft-language-same = Sama kuin nyt ({ $language })

## Shared words

common-ok = OK
common-cancel = Kumoa
common-reboot = Käynnistä uudelleen

## What each app is (shown under its name; search matches these words too)

app-loom = Tiedostonhallinta
app-loom-search = tiedostot, kansiot, resurssienhallinta
app-spindle = Pääte
app-spindle-search = terminaali, konsoli, komentorivi
app-tatami = Asetukset
app-tatami-search = järjestelmäasetukset, ohjauspaneeli
app-kaleidoscope = Verkkoselain
app-kaleidoscope-search = internet, netti, selain
app-quil = Koodieditori
app-quil-search = tekstieditori, ohjelmointi
app-jot = Muistiinpanot
app-jot-search = muistio, teksti
app-qupid = Mediasoitin
app-qupid-search = video, musiikki, elokuvat
app-patchwork = Sovelluskauppa
app-patchwork-search = sovellukset, ohjelmat, varttaa
app-dreamroot = Kalenteri
app-dreamroot-search = päivämäärä, tapahtumat, aikataulu
app-abacus = Laskin
app-abacus-search = laskea, matematiikka
app-moan = Musiikkistudio
app-moan-search = ääni, äänitys
app-splicy = Videoeditori
app-splicy-search = elokuva, leikkaus
app-polyamour = 3D-studio
app-polyamour-search = 3d, mallinnus, animaatio
app-assuit = Tekstinkäsittely
app-assuit-search = asiakirjat, kirjoittaminen
app-spreadeagle = Taulukkolaskenta
app-spreadeagle-search = taulukot, laskentataulukko
app-mirror = Kamera
app-mirror-search = kuva, verkkokamera
app-vegavis = Tekoälyavustaja
app-vegavis-search = avustaja, chatti, tekoäly, ai
app-sexport = Pelikäynnistin
app-sexport-search = pelit, pelaa
app-mesh = Järjestelmänvalvonta
app-mesh-search = tehtävät, prosessit, toiminta
app-whorl = Palautuskonsoli
app-whorl-search = palautus, pelastus

## Setup assistant, every step

setup-assistant = Käyttöönottoapuri
setup-keyboard-title = Valitse näppäimistö
setup-keyboard-sub = Valitse asettelu, joka vastaa näppäimistösi näppäimiä.
setup-layout-us = Englanti (Yhdysvallat, QWERTY)
setup-zone-title = Valitse aikavyöhyke
setup-zone-sub = Rajaa luetteloa kirjoittamalla kaupunki tai alue ja valitse sitten omasi.
setup-zone-search = Etsi: kaupunki tai alue
setup-zone-none = Ei osumia. Poista muutama kirjain, niin näet lisää vyöhykkeitä.
setup-account-title = Luo tili
setup-account-sub = Nimesi tervehtii sinua lukitusnäytöllä. Salasana lukitsee sen ja suojaa tiedostosi.
setup-name = Nimesi
setup-name-missing = Nimesi (vielä täyttämättä)
setup-name-placeholder = Näkyy lukitusnäytöllä
setup-password = Salasana
setup-confirm = Vahvista salasana
setup-password-mismatch = Salasanat eivät täsmää. Kirjoita se uudelleen Vahvista-kenttään.
setup-password-confirm-needed = Kirjoita sama salasana uudelleen Vahvista-kenttään.
setup-password-confirm-now = Kirjoita se nyt uudelleen Vahvista-kenttään.
setup-password-none = Jätä molemmat tyhjiksi, jos haluat käyttää { -brand }-järjestelmää ilman salasanaa.
setup-password-match = Salasanat täsmäävät.
setup-phone-title = Kirjaudu puhelimella
setup-phone-ready = Skannaa koodi puhelimesi { -leeloo } -sovelluksella.
setup-phone-soon = { -leeloo } -kirjautuminen tulee pian: skannaa koodi puhelimellasi.
setup-phone-later = Lisää se myöhemmin kohdassa Käyttäjät ja tilit.
setup-phone-scan = Skannaa koodi puhelimen kameralla, niin sen pääsyavain lisätään.
setup-phone-optional = Valinnainen: voit lisätä sen myöhemmin kohdassa Käyttäjät ja tilit.
setup-phone-added = Puhelimesi on lisätty. Valitse lukitusnäytöllä Kirjaudu puhelimella.
setup-phone-another = Lisää toinen myöhemmin kohdassa Käyttäjät ja tilit.
setup-phone-add = Lisää puhelin…
setup-idle-sub = Mitä tietokone tekee, kun poistut sen ääreltä.
setup-idle-short = Himmennä 5 minuutin, lukitse 10 ja sammuta näyttö 15 minuutin kuluttua
setup-idle-long = Himmennä 10 minuutin, lukitse 15 ja sammuta näyttö 30 minuutin kuluttua
setup-idle-never = Älä koskaan himmennä, lukitse tai sammuta näyttöä
setup-done-title = Kaikki on valmista
setup-done-sub = Kaikkea tässä voi muuttaa myöhemmin { -tatami }-sovelluksessa.
setup-done-language = Kieli
setup-done-zone = Aikavyöhyke
setup-done-password = Salasana
setup-done-password-set = Asetettu
setup-done-password-none = Ei ole
setup-done-opening = Avataan { -tatami }…
setup-finish-button = Valmis
setup-continue-no-password = Jatka ilman salasanaa
setup-banner-title = Viimeistele { -brand }-järjestelmän käyttöönotto
setup-banner-sub = Aikavyöhyke, tili ja näytön lukitus odottavat vielä.
setup-banner-button = Jatka käyttöönottoa

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Ulkoasu
ui-desktop-widgets = Työpöytä ja widgetit
ui-displays = Näytöt
ui-sound = Ääni
ui-trackpad-mouse = Ohjauslevy ja hiiri
ui-keyboard = Näppäimistö
ui-language-region = Kieli ja alue
ui-accessibility = Käyttöapu
ui-lock-screen-power = Lukitusnäyttö ja virta
ui-users-accounts = Käyttäjät ja tilit
ui-date-time = Päivämäärä ja aika
ui-privacy-security = Tietosuoja ja suojaus
ui-apps-notifications = Sovellukset ja ilmoitukset
ui-storage = Tallennustila
ui-software-update = Ohjelmistopäivitys
ui-about = Tietoja
ui-trackpad = Ohjauslevy
ui-scroll-spaces = Vieritys ja tilat
ui-mouse = Hiiri
ui-output = Ulostulo
ui-display = Näyttö
ui-night-light = Yövalo
ui-wallpaper-widgets = Taustakuva ja widgetit
ui-hot-corners = Aktiiviset kulmat
ui-text-input = Tekstinsyöttö
ui-shortcuts = Pikanäppäimet
ui-the-grafted-system-starts-with = Vartettu järjestelmä käynnistyy näillä
ui-lock-screen = Lukitusnäyttö
ui-energy = Energia
ui-vision = Näkö
ui-default-apps = Oletussovellukset
ui-open-at-login = Avaa kirjauduttaessa
ui-hide-notifications-from = Kätke ilmoitukset sovelluksilta
ui-language = Kieli
ui-menus-messages-and-apps = Valikot, viestit ja sovellukset
ui-formats = Muotoilut
ui-how-dates-times-and-numbers-are-written = Miten päivämäärät, kellonajat ja luvut kirjoitetaan
ui-keyboard-layout = Näppäimistöasettelu
ui-super-ctrl-space-switches-layouts = Super+Ctrl+välilyönti vaihtaa asettelua
ui-time-zone = Aikavyöhyke
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Muutokset tulevat voimaan heti, ilman uudelleenkäynnistystä. Luonnoksiksi merkittyjä käännöksiä tarkistavat äidinkieliset puhujat.
ui-samples = Esimerkit
ui-date = Päivämäärä
ui-time = Aika
ui-number = Luku
ui-week-starts-on = Viikon ensimmäinen päivä
