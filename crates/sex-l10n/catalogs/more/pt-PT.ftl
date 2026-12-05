# SexOS system catalogue: Portuguese (Portugal), with Portugal's own words (ecrã, ficheiro, palavra-passe, telemóvel, definições), not Brazilian text respelled.
# status: machine-draft
# Drafted by a machine; a native speaker must review it before it is marked reviewed.

## Languages page and the language step

language-title = Idioma
language-subtitle = Escolha o idioma que o { -brand } utiliza em menus, mensagens e aplicações.
language-search = Procurar idiomas
language-count = { $count ->
    [one] { $count } idioma
   *[other] { $count } idiomas
}
language-suggested = Sugerido
language-in-use = Em utilização
language-review-note = Esta tradução foi preparada por uma máquina e está a ser revista por falantes nativos.
language-applies-now = A alteração aplica-se de imediato, sem reiniciar.
language-formats = Formatos
language-formats-subtitle = Como se escrevem as datas, as horas e os números
language-formats-follow = Igual ao idioma
language-sample-date = Data
language-sample-time = Hora
language-sample-number = Número
language-keyboards = Teclados e introdução
language-keyboard-missing = O teclado { $layout } ainda não está disponível.
language-input-pinyin = Introdução em pinyin
language-input-zhuyin = Introdução em zhuyin (bopomofo)
language-input-japanese = Introdução em japonês (romaji e kana)
language-input-hangul = Introdução em coreano (2 conjuntos)
language-input-vietnamese = Introdução em vietnamita (Telex)
language-rtl = Disposição da direita para a esquerda
language-spelling = Dicionários ortográficos

## Setup assistant

setup-welcome = Damos-lhe as boas-vindas ao { -brand }
setup-pick-language = Escolha o seu idioma para começar.
setup-needs-language = Escolha um idioma para continuar.
setup-step-language = Idioma
setup-step-keyboard = Teclado
setup-step-zone = Fuso horário
setup-step-account = Conta
setup-step-idle = Ecrã e bloqueio
setup-continue = Continuar
setup-back = Voltar
setup-later = Configurar mais tarde
setup-finish = Começar a utilizar o { -brand }
setup-needs-zone = Escolha o seu fuso horário para continuar.

## Grafting SexOS onto a disk

graft-language = Idioma do sistema enxertado
graft-language-same = O mesmo de agora ({ $language })

## Shared words

common-ok = OK
common-cancel = Cancelar
common-reboot = Reiniciar

## What each app is (shown under its name; search matches these words too)

app-loom = Gestor de ficheiros
app-loom-search = ficheiros, pastas, explorador
app-spindle = Terminal
app-spindle-search = consola, linha de comandos
app-tatami = Definições
app-tatami-search = preferências, painel de controlo
app-kaleidoscope = Navegador web
app-kaleidoscope-search = internet, web, browser
app-quil = Editor de código
app-quil-search = editor de texto, programação
app-jot = Notas
app-jot-search = bloco de notas, texto
app-qupid = Leitor multimédia
app-qupid-search = vídeo, música, filmes
app-patchwork = Loja de aplicações
app-patchwork-search = aplicações, programas, enxertar
app-dreamroot = Calendário
app-dreamroot-search = data, eventos, agenda
app-abacus = Calculadora
app-abacus-search = contas, matemática
app-moan = Estúdio de música
app-moan-search = áudio, gravação
app-splicy = Editor de vídeo
app-splicy-search = montagem, filmes
app-polyamour = Estúdio 3D
app-polyamour-search = 3d, modelação, animação
app-assuit = Processador de texto
app-assuit-search = documentos, escrever
app-spreadeagle = Folha de cálculo
app-spreadeagle-search = tabelas, folhas
app-mirror = Câmara
app-mirror-search = foto, webcam
app-vegavis = Assistente de IA
app-vegavis-search = assistente, chat, ia
app-sexport = Lançador de jogos
app-sexport-search = jogos, jogar
app-mesh = Monitor do sistema
app-mesh-search = tarefas, processos, atividade
app-whorl = Consola de recuperação
app-whorl-search = recuperação, salvamento

## Setup assistant, every step

setup-assistant = Assistente de configuração
setup-keyboard-title = Escolha o seu teclado
setup-keyboard-sub = Escolha a disposição que corresponde às teclas do seu teclado.
setup-layout-us = Inglês dos EUA (QWERTY)
setup-zone-title = Escolha o seu fuso horário
setup-zone-sub = Escreva uma cidade ou região para reduzir a lista e depois escolha a sua.
setup-zone-search = Procurar: cidade ou região
setup-zone-none = Sem resultados. Apague algumas letras para ver mais fusos.
setup-account-title = Crie a sua conta
setup-account-sub = O seu nome recebe-o no ecrã bloqueado. Uma palavra-passe bloqueia-o e protege os seus ficheiros.
setup-name = O seu nome
setup-name-missing = O seu nome (ainda por preencher)
setup-name-placeholder = Aparece no ecrã bloqueado
setup-password = Palavra-passe
setup-confirm = Confirmar palavra-passe
setup-password-mismatch = As palavras-passe não coincidem. Escreva-a novamente em Confirmar.
setup-password-confirm-needed = Escreva a mesma palavra-passe novamente em Confirmar.
setup-password-confirm-now = Agora escreva-a novamente em Confirmar.
setup-password-none = Deixe ambas em branco para utilizar o { -brand } sem palavra-passe.
setup-password-match = As palavras-passe coincidem.
setup-phone-title = Iniciar sessão com o telemóvel
setup-phone-ready = Leia o código com o { -leeloo } no seu telemóvel.
setup-phone-soon = O início de sessão com o { -leeloo } chega em breve: leia um código com o telemóvel.
setup-phone-later = Adicione-o mais tarde em Utilizadores e contas.
setup-phone-scan = Leia um código com a câmara do telemóvel para adicionar a respetiva chave de acesso.
setup-phone-optional = Opcional: pode adicioná-lo mais tarde em Utilizadores e contas.
setup-phone-added = O seu telemóvel foi adicionado. Escolha Iniciar sessão com o telemóvel no ecrã bloqueado.
setup-phone-another = Adicione outro mais tarde em Utilizadores e contas.
setup-phone-add = Adicionar telemóvel…
setup-idle-sub = O que o computador faz quando se afasta.
setup-idle-short = Escurecer após 5 minutos, bloquear após 10, desligar o ecrã após 15
setup-idle-long = Escurecer após 10 minutos, bloquear após 15, desligar o ecrã após 30
setup-idle-never = Nunca escurecer, bloquear nem desligar o ecrã
setup-done-title = Está tudo pronto
setup-done-sub = Tudo isto pode ser alterado mais tarde em { -tatami }.
setup-done-language = Idioma
setup-done-zone = Fuso horário
setup-done-password = Palavra-passe
setup-done-password-set = Definida
setup-done-password-none = Nenhuma
setup-done-opening = A abrir { -tatami }…
setup-finish-button = Terminar
setup-continue-no-password = Continuar sem palavra-passe
setup-banner-title = Termine a configuração do { -brand }
setup-banner-sub = O fuso horário, a conta e o bloqueio do ecrã ainda estão por tratar.
setup-banner-button = Continuar a configuração

## Tatami interface labels (ui-*, the English label as id)

ui-wi-fi = Wi-Fi
ui-bluetooth = Bluetooth
ui-appearance = Aspeto
ui-desktop-widgets = Secretária e widgets
ui-displays = Monitores
ui-sound = Som
ui-trackpad-mouse = Trackpad e rato
ui-keyboard = Teclado
ui-language-region = Idioma e região
ui-accessibility = Acessibilidade
ui-lock-screen-power = Ecrã bloqueado e energia
ui-users-accounts = Utilizadores e contas
ui-date-time = Data e hora
ui-privacy-security = Privacidade e segurança
ui-apps-notifications = Aplicações e notificações
ui-storage = Armazenamento
ui-software-update = Atualização de software
ui-about = Acerca
ui-trackpad = Trackpad
ui-scroll-spaces = Deslocação e espaços
ui-mouse = Rato
ui-output = Saída
ui-display = Monitor
ui-night-light = Luz noturna
ui-wallpaper-widgets = Fundo e widgets
ui-hot-corners = Cantos ativos
ui-text-input = Introdução de texto
ui-shortcuts = Atalhos
ui-the-grafted-system-starts-with = O sistema enxertado começa com
ui-lock-screen = Ecrã bloqueado
ui-energy = Energia
ui-vision = Visão
ui-default-apps = Aplicações predefinidas
ui-open-at-login = Abrir ao iniciar sessão
ui-hide-notifications-from = Ocultar notificações de
ui-language = Idioma
ui-menus-messages-and-apps = Menus, mensagens e aplicações
ui-formats = Formatos
ui-how-dates-times-and-numbers-are-written = Como se escrevem as datas, as horas e os números
ui-keyboard-layout = Disposição do teclado
ui-super-ctrl-space-switches-layouts = Super+Ctrl+Espaço muda de disposição
ui-time-zone = Fuso horário
ui-changes-apply-right-away-without-a-reboot-translations-marked-as-drafts-are-being-checked-by-native-speakers = As alterações aplicam-se de imediato, sem reiniciar. As traduções marcadas como rascunhos estão a ser revistas por falantes nativos.
ui-samples = Exemplos
ui-date = Data
ui-time = Hora
ui-number = Número
ui-week-starts-on = A semana começa em
