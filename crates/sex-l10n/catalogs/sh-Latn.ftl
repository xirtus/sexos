# SexOS system catalogue: Serbo-Croatian, Latin script (ijekavian, shared vocabulary
# where the standards differ). The Cyrillic catalogue is this one respelled letter
# for letter at load time (src/translit.rs); never write a separate sh-Cyrl file.
# status: machine-draft
# model-review: 2026-12-05 (terms, plurals, formality and punctuation checked by a model;
#   notes in docs/l10n/REVIEW_2026_12_05.md). Still a draft until a native speaker signs it off.
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

language-title = Jezik
language-subtitle = Odaberite jezik koji { -brand } koristi za izbornike, poruke i aplikacije.
language-search = Pretraži jezike
language-count = { $count ->
    [one] { $count } jezik
    [few] { $count } jezika
   *[other] { $count } jezika
}
language-suggested = Predloženo
language-in-use = U upotrebi
language-review-note = Ovaj prijevod je pripremila mašina i provjeravaju ga izvorni govornici.
language-applies-now = Promjena važi odmah, bez ponovnog pokretanja.
language-formats = Formati
language-formats-subtitle = Kako se pišu datumi, vrijeme i brojevi
language-formats-follow = Isto kao jezik
language-sample-date = Datum
language-sample-time = Vrijeme
language-sample-number = Broj
language-keyboards = Tastature i unos
language-keyboard-missing = Tastatura { $layout } još nije dostupna.
language-input-pinyin = Unos pinjinom
language-input-zhuyin = Unos džujinom (bopomofo)
language-input-japanese = Japanski unos (romadži i kana)
language-input-hangul = Korejski unos (2 skupa)
language-input-vietnamese = Vijetnamski unos (Telex)
language-rtl = Raspored zdesna nalijevo
language-spelling = Pravopisni rječnici

setup-welcome = Dobro došli u { -brand }
setup-pick-language = Za početak odaberite svoj jezik.
setup-needs-language = Odaberite jezik da biste nastavili.
setup-step-language = Jezik
setup-step-keyboard = Tastatura
setup-step-zone = Vremenska zona
setup-step-account = Nalog
setup-step-idle = Ekran i zaključavanje
setup-continue = Nastavi
setup-back = Nazad
setup-later = Podesi kasnije
setup-finish = Počnite koristiti { -brand }
setup-needs-zone = Odaberite vremensku zonu da biste nastavili.

graft-language = Jezik kalemljenog sistema
graft-language-same = Isto kao sada ({ $language })

common-ok = U redu
common-cancel = Otkaži
common-reboot = Ponovo pokreni

app-loom = Upravitelj datoteka
app-loom-search = datoteke, fajlovi, mape, fascikle
app-spindle = Terminal
app-spindle-search = konzola, komandna linija
app-tatami = Podešavanja
app-tatami-search = postavke, kontrolna tabla
app-kaleidoscope = Veb pregledač
app-kaleidoscope-search = internet, preglednik
app-quil = Uređivač koda
app-quil-search = uređivač teksta, programiranje
app-jot = Bilješke
app-jot-search = beleške, tekst
app-qupid = Medijski plejer
app-qupid-search = video, muzika, glazba, filmovi
app-patchwork = Prodavnica aplikacija
app-patchwork-search = aplikacije, programi, kalemiti
app-dreamroot = Kalendar
app-dreamroot-search = datum, događaji
app-abacus = Kalkulator
app-abacus-search = matematika
app-moan = Muzički studio
app-moan-search = zvuk, snimanje
app-splicy = Uređivač videa
app-splicy-search = montaža, filmovi
app-polyamour = 3D studio
app-polyamour-search = modelovanje, animacija
app-assuit = Obrada teksta
app-assuit-search = dokumenti
app-spreadeagle = Tabelarni proračun
app-spreadeagle-search = tabele, tablice
app-mirror = Kamera
app-mirror-search = fotografija, vebkamera
app-vegavis = AI asistent
app-vegavis-search = asistent, čet
app-sexport = Pokretač igara
app-sexport-search = igre, igrati
app-mesh = Nadzor sistema
app-mesh-search = zadaci, procesi, aktivnost
app-whorl = Konzola za oporavak
app-whorl-search = oporavak, spašavanje

setup-assistant = Pomoćnik za podešavanje
setup-keyboard-title = Odaberite tastaturu
setup-keyboard-sub = Odaberite raspored koji odgovara tipkama na vašoj tastaturi.
setup-layout-us = Američki engleski (QWERTY)
setup-zone-title = Odaberite vremensku zonu
setup-zone-sub = Upišite grad ili regiju da suzite popis, pa odaberite svoju.
setup-zone-search = Traži: grad ili regija
setup-zone-none = Nema rezultata. Obrišite nekoliko slova da vidite više zona.
setup-account-title = Napravite nalog
setup-account-sub = Vaše ime vas dočekuje na zaključanom ekranu. Lozinka ga zaključava i štiti vaše datoteke.
setup-name = Vaše ime
setup-name-missing = Vaše ime (još nije upisano)
setup-name-placeholder = Prikazuje se na zaključanom ekranu
setup-password = Lozinka
setup-confirm = Potvrdite lozinku
setup-password-mismatch = Lozinke se ne podudaraju. Upišite je ponovo u Potvrdu.
setup-password-confirm-needed = Upišite istu lozinku ponovo u Potvrdu.
setup-password-confirm-now = Sada je upišite ponovo u Potvrdu.
setup-password-none = Ostavite oba polja prazna da koristite { -brand } bez lozinke.
setup-password-match = Lozinke se podudaraju.
setup-phone-title = Prijava telefonom
setup-phone-ready = Skenirajte kod aplikacijom { -leeloo } na telefonu.
setup-phone-soon = Prijava preko { -leeloo } stiže uskoro: skenirajte kod telefonom.
setup-phone-later = Dodajte je kasnije u Korisnicima i nalozima.
setup-phone-scan = Skenirajte kod kamerom telefona da dodate njegov pristupni ključ.
setup-phone-optional = Neobavezno: možete ga dodati kasnije u Korisnicima i nalozima.
setup-phone-added = Telefon je dodat. Na zaključanom ekranu izaberite Prijava telefonom.
setup-phone-another = Dodajte još jedan kasnije u Korisnicima i nalozima.
setup-phone-add = Dodaj telefon…
setup-idle-sub = Šta računar radi kad odete od njega.
setup-idle-short = Zatamni nakon 5 minuta, zaključaj nakon 10, ugasi ekran nakon 15
setup-idle-long = Zatamni nakon 10 minuta, zaključaj nakon 15, ugasi ekran nakon 30
setup-idle-never = Nikad ne zatamnjuj, ne zaključavaj i ne gasi ekran
setup-done-title = Sve je spremno
setup-done-sub = Sve ovo možete kasnije promijeniti u aplikaciji { -tatami }.
setup-done-language = Jezik
setup-done-zone = Vremenska zona
setup-done-password = Lozinka
setup-done-password-set = Postavljena
setup-done-password-none = Nema
setup-done-opening = Otvaranje aplikacije { -tatami }…
setup-finish-button = Završi
setup-continue-no-password = Nastavi bez lozinke
setup-banner-title = Završite podešavanje sistema { -brand }
setup-banner-sub = Vremenska zona, nalog i zaključavanje ekrana još čekaju.
setup-banner-button = Nastavi podešavanje

## Tatami interface labels (ui-*, the English label as id)
ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Izgled
ui-desktop-widgets = Radna površina i vidžeti
ui-displays = Ekrani
ui-sound = Zvuk
ui-trackpad-mouse = Dodirna ploča i miš
ui-keyboard = Tastatura
ui-language-region = Jezik i regija
ui-accessibility = Pristupačnost
ui-lock-screen-power = Zaključani ekran i napajanje
ui-users-accounts = Korisnici i nalozi
ui-date-time = Datum i vrijeme
ui-privacy-security = Privatnost i sigurnost
ui-apps-notifications = Aplikacije i obavještenja
ui-storage = Pohrana
ui-software-update = Ažuriranje softvera
ui-about = O sistemu
ui-trackpad = Dodirna ploča
ui-scroll-spaces = Pomicanje i prostori
ui-mouse = Miš
ui-output = Izlaz
ui-display = Ekran
ui-night-light = Noćno svjetlo
ui-wallpaper-widgets = Pozadina i vidžeti
ui-hot-corners = Aktivni uglovi
ui-text-input = Unos teksta
ui-shortcuts = Prečice
ui-the-grafted-system-starts-with = Kalemljeni sistem počinje s
ui-lock-screen = Zaključani ekran
ui-energy = Energija
ui-vision = Vid
ui-default-apps = Zadane aplikacije
ui-open-at-login = Otvori pri prijavi
ui-hide-notifications-from = Sakrij obavještenja od
ui-language = Jezik
ui-menus-messages-and-apps = Izbornici, poruke i aplikacije
ui-formats = Formati
ui-how-dates-times-and-numbers-are-written = Kako se pišu datumi, vrijeme i brojevi
ui-keyboard-layout = Raspored tastature
ui-super-ctrl-space-switches-layouts = Super+Ctrl+Razmak mijenja raspored
ui-time-zone = Vremenska zona
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Promjene vrijede odmah, bez ponovnog pokretanja. Prijevode označene kao nacrt provjeravaju izvorni govornici.
ui-samples = Primjeri
ui-date = Datum
ui-time = Vrijeme
ui-number = Broj
ui-week-starts-on = Sedmica počinje
