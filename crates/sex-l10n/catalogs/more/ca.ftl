# SexOS system catalogue: Catalan.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Idioma
language-subtitle = Tria l’idioma que { -brand } fa servir als menús, missatges i aplicacions.
language-search = Cerca idiomes
language-count = { $count ->
    [one] Un idioma
   *[other] { $count } idiomes
}
language-suggested = Suggerit
language-in-use = En ús
language-review-note = Aquesta traducció l’ha preparada una màquina i l’estan revisant parlants nadius.
language-applies-now = El canvi s’aplica de seguida, sense reiniciar.
language-formats = Formats
language-formats-subtitle = Com s’escriuen les dates, les hores i els nombres
language-formats-follow = Igual que l’idioma
language-sample-date = Data
language-sample-time = Hora
language-sample-number = Nombre
language-keyboards = Teclats i entrada
language-keyboard-missing = El teclat { $layout } encara no està disponible.
language-input-pinyin = Entrada pinyin
language-input-zhuyin = Entrada zhuyin (bopomofo)
language-input-japanese = Entrada japonesa (romaji i kana)
language-input-hangul = Entrada coreana (2 jocs)
language-input-vietnamese = Entrada vietnamita (Telex)
language-rtl = Disposició de dreta a esquerra
language-spelling = Diccionaris ortogràfics

## Setup assistant

setup-welcome = Et donem la benvinguda a { -brand }
setup-pick-language = Tria el teu idioma per començar.
setup-needs-language = Tria un idioma per continuar.
setup-step-language = Idioma
setup-step-keyboard = Teclat
setup-step-zone = Zona horària
setup-step-account = Compte
setup-step-idle = Pantalla i bloqueig
setup-continue = Continua
setup-back = Enrere
setup-later = Configura més tard
setup-finish = Comença a fer servir { -brand }
setup-needs-zone = Tria la teva zona horària per continuar.

## Grafting SexOS onto a disk

graft-language = Idioma del sistema empeltat
graft-language-same = El mateix que ara ({ $language })

## Shared words

common-ok = D’acord
common-cancel = Cancel·la
common-reboot = Reinicia

## What each app is (shown under its name; search matches these words too)

app-loom = Gestor de fitxers
app-loom-search = fitxers, arxius, carpetes, explorador
app-spindle = Terminal
app-spindle-search = consola, línia d’ordres
app-tatami = Configuració
app-tatami-search = preferències, ajustos, tauler de control
app-kaleidoscope = Navegador web
app-kaleidoscope-search = internet, web, navegador
app-quil = Editor de codi
app-quil-search = editor de text, programació
app-jot = Notes
app-jot-search = bloc de notes, text
app-qupid = Reproductor multimèdia
app-qupid-search = vídeo, música, pel·lícules
app-patchwork = Botiga d’aplicacions
app-patchwork-search = aplicacions, programes, empeltar
app-dreamroot = Calendari
app-dreamroot-search = data, esdeveniments, agenda
app-abacus = Calculadora
app-abacus-search = comptes, matemàtiques
app-moan = Estudi de música
app-moan-search = àudio, gravació
app-splicy = Editor de vídeo
app-splicy-search = muntatge, pel·lícules
app-polyamour = Estudi 3D
app-polyamour-search = 3d, modelatge, animació
app-assuit = Processador de textos
app-assuit-search = documents, escriure
app-spreadeagle = Full de càlcul
app-spreadeagle-search = taules, fulls
app-mirror = Càmera
app-mirror-search = foto, càmera web
app-vegavis = Assistent d’IA
app-vegavis-search = assistent, xat, ia
app-sexport = Llançador de jocs
app-sexport-search = jocs, jugar
app-mesh = Monitor del sistema
app-mesh-search = tasques, processos, activitat
app-whorl = Consola de recuperació
app-whorl-search = recuperació, rescat

## Setup assistant, every step

setup-assistant = Assistent de configuració
setup-keyboard-title = Tria el teu teclat
setup-keyboard-sub = Tria la disposició que coincideix amb les tecles del teu teclat.
setup-layout-us = Anglès dels EUA (QWERTY)
setup-zone-title = Tria la teva zona horària
setup-zone-sub = Escriu una ciutat o regió per reduir la llista i després tria la teva.
setup-zone-search = Cerca: ciutat o regió
setup-zone-none = No hi ha coincidències. Esborra algunes lletres per veure més zones.
setup-account-title = Crea el teu compte
setup-account-sub = El teu nom et rep a la pantalla de bloqueig. Una contrasenya la bloqueja i protegeix els teus fitxers.
setup-name = El teu nom
setup-name-missing = El teu nom (encara per omplir)
setup-name-placeholder = Es mostra a la pantalla de bloqueig
setup-password = Contrasenya
setup-confirm = Confirma la contrasenya
setup-password-mismatch = Les contrasenyes no coincideixen. Torna-la a escriure a Confirma.
setup-password-confirm-needed = Torna a escriure la mateixa contrasenya a Confirma.
setup-password-confirm-now = Ara torna-la a escriure a Confirma.
setup-password-none = Deixa-les totes dues buides per fer servir { -brand } sense contrasenya.
setup-password-match = Les contrasenyes coincideixen.
setup-phone-title = Inicia la sessió amb el telèfon
setup-phone-ready = Escaneja el codi amb { -leeloo } al telèfon.
setup-phone-soon = L’inici de sessió amb { -leeloo } arribarà aviat: escaneja un codi amb el telèfon.
setup-phone-later = Afegeix-lo més tard a Usuaris i comptes.
setup-phone-scan = Escaneja un codi amb la càmera del telèfon per afegir-ne la clau d’accés.
setup-phone-optional = Opcional: el pots afegir més tard a Usuaris i comptes.
setup-phone-added = El telèfon s’ha afegit. Tria Inicia la sessió amb el telèfon a la pantalla de bloqueig.
setup-phone-another = Afegeix-ne un altre més tard a Usuaris i comptes.
setup-phone-add = Afegeix un telèfon…
setup-idle-sub = Què fa l’ordinador quan te n’allunyes.
setup-idle-short = Atenua al cap de 5 minuts, bloqueja al cap de 10, apaga la pantalla al cap de 15
setup-idle-long = Atenua al cap de 10 minuts, bloqueja al cap de 15, apaga la pantalla al cap de 30
setup-idle-never = No atenuïs, bloquegis ni apaguis mai la pantalla
setup-done-title = Tot a punt
setup-done-sub = Tot això es pot canviar més tard a { -tatami }.
setup-done-language = Idioma
setup-done-zone = Zona horària
setup-done-password = Contrasenya
setup-done-password-set = Definida
setup-done-password-none = Cap
setup-done-opening = S’està obrint { -tatami }…
setup-finish-button = Acaba
setup-continue-no-password = Continua sense contrasenya
setup-banner-title = Acaba de configurar { -brand }
setup-banner-sub = La zona horària, el compte i el bloqueig de pantalla encara esperen.
setup-banner-button = Continua la configuració

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Aparença
ui-desktop-widgets = Escriptori i ginys
ui-displays = Pantalles
ui-sound = So
ui-trackpad-mouse = Trackpad i ratolí
ui-keyboard = Teclat
ui-language-region = Idioma i regió
ui-accessibility = Accessibilitat
ui-lock-screen-power = Pantalla de bloqueig i energia
ui-users-accounts = Usuaris i comptes
ui-date-time = Data i hora
ui-privacy-security = Privacitat i seguretat
ui-apps-notifications = Aplicacions i notificacions
ui-storage = Emmagatzematge
ui-software-update = Actualització de programari
ui-about = Informació
ui-trackpad = Trackpad
ui-scroll-spaces = Desplaçament i espais
ui-mouse = Ratolí
ui-output = Sortida
ui-display = Pantalla
ui-night-light = Llum nocturna
ui-wallpaper-widgets = Fons i ginys
ui-hot-corners = Cantonades actives
ui-text-input = Entrada de text
ui-shortcuts = Dreceres
ui-the-grafted-system-starts-with = El sistema empeltat comença amb
ui-lock-screen = Pantalla de bloqueig
ui-energy = Energia
ui-vision = Visió
ui-default-apps = Aplicacions per defecte
ui-open-at-login = Obre en iniciar la sessió
ui-hide-notifications-from = Amaga les notificacions de
ui-language = Idioma
ui-menus-messages-and-apps = Menús, missatges i aplicacions
ui-formats = Formats
ui-how-dates-times-and-numbers-are-written = Com s’escriuen les dates, les hores i els nombres
ui-keyboard-layout = Disposició del teclat
ui-super-ctrl-space-switches-layouts = Súper+Ctrl+Espai canvia de disposició
ui-time-zone = Zona horària
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = Els canvis s’apliquen de seguida, sense reiniciar. Les traduccions marcades com a esborranys les estan revisant parlants nadius.
ui-samples = Mostres
ui-date = Data
ui-time = Hora
ui-number = Nombre
ui-week-starts-on = La setmana comença en
