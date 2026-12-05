# 2026-12-05 Valentine mail app (mega wave L10, slice 1)

Valentine (apps/valentine, colour Rose #c2185b) is the native mail app: IMAP + SMTP,
threads, search, offline store, outbox with retry, KMail keys, guided account setup.

What changed
- crates/sex-mail: store (accounts, folders, summaries, providers), sync (UIDVALIDITY
  reset, flag/removal sync via UID FETCH FLAGS, newest-first rounds), search
  (from:/to:/subject:/is:/has:, phrases, -word, accent folding), compose
  (multipart/alternative from light markdown, attachments, quoted-printable, Bcc kept out
  of headers, reply/reply-all/forward), outbox (30 s doubling backoff to 30 min, 5xx =
  refused), date. IMAP gains MOVE/COPY fallback, EXPUNGE, CREATE, NOOP. Fixture server
  speaks UIDPLUS + MOVE.
- Passwords never reach Valentine: leeloo-keychain fills `{{secret NAME plain USER}}`
  (SASL PLAIN) and `{{secret NAME xoauth2 USER}}` placeholders inside sexnet, only on the
  app's own TLS flow to the entry's hosts. sex_app TcpStream gains start_tls and
  write_secret. Only Settings adds entries: Valentine launches `tatami keychain\tNAME\tHOSTS\tvalentine`
  and Settings opens Accounts with the form prefilled.
- TLS_ALPN_NONE_FLAG (sex-pdx web, bit 17): mail TLS offers no ALPN.
- Weft: multi-line text area (`text_area`), Enter = newline, Ctrl+Enter always reaches commands.
- Icon (envelope + wax heart), tint line, Super panel entry ("mail", "email"), l10n names
  in all 19 catalogs, build spec stage, CI host test.

Owed (later slices): JMAP, OAuth2 for Google/Microsoft (client registration), IMAP IDLE,
HTML rendering (stripped text now, remote content blocked), time zone offset (UTC now),
encryption at rest via keychain SEAL, QEMU gate against the fixture server, catalog row
via the L02 registry, x17 check with a real account.
