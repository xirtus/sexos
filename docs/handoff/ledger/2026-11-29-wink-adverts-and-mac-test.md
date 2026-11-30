# Wink: phone adverts reach Files; a Mac test tool

- `sex-bt`: LE adverts carrying FIDO hybrid service data (UUID 0xFFF9, 20 bytes) become
  `Note::Hybrid`, not a listed device.
- Cufflinks hands each new advert (repeats at most once a second) to Files with
  `sex_pdx::wink_advert` (op 0x2D7, three PUT words, no reply). Log line
  `[cufflinks.wink] advert=1` only; the bytes are never logged.
- Files (`wink_adverts.rs`) keeps the last 4 in memory, 30 s, for Tatami and the Shell
  (lock screen) only: LATEST then three GETs.
- `tools/wink-mac`: its own Cargo workspace (btleplug, tokio-tungstenite). `add` saves a
  test passkey from a real phone, `sign-in` checks a real assertion, both through the
  same `leeloo-wink` code SexOS uses. Writes `wink-test-passkey.txt` (public key only)
  and a temporary `wink-qr.svg` that it opens on screen.
- Next: the tunnel WebSocket on SexOS (`sex_app::net::Duplex`), Files verbs that make the
  challenge and check the phone's answer, Tatami "Add your phone", lock screen "Sign in
  with phone".

## Files checks the phone (same day)

- `sex_config::account` new verbs: BLOB_PUT 6 (8-byte chunks, no reply), ADD_PHONE 7
  (Settings only: the phone's makeCredential answer becomes a Device on the account),
  CHALLENGE 8 (piece 0 makes a fresh one; 6 pieces of the client data hash), SIGN_IN 9
  (the getAssertion answer, verified with `leeloo_wink::webauthn::verify_assertion`
  against the account's passkeys; the challenge is used once, 180 s). Statuses WRONG 5,
  STALE 6. RP `passport.xirtus.com`, so one passkey serves SexOS and Passport on the web.
- Callers: Settings (`tatami`) and the Shell (lock screen, PD 3). `serve` takes `lock`.
- The `accounts` feature now pulls leeloo-wink crypto into Files (P-256 verify).
- Proven against a real Android on the Mac (`tools/wink-mac`); the QR look is
  `leeloo_wink::qr_art` (square modules on ivory, gold frame on navy).

## Tatami: Add Phone (Wink) and picture swatches

- Users & Accounts has "Add Phone..." once the account has a name. It opens the Leeloo
  card (navy, gold double frame, Kufic bands, ivory square-module QR from
  `leeloo_wink::qr_art`). `apps/settings/src/wink.rs` runs the hybrid session: it reads
  adverts from Files (`wink_advert` LATEST/GET), opens the tunnel over
  `sex_app::net::Duplex`, does the Noise handshake, sends makeCredential and hands the
  attestation to Files (`account` ADD_PHONE). It sends the shutdown frame and lets the
  phone hang up. Logs `[settings.wink] ...`; no advert bytes or keys are logged.
- The session is stepped on every pass of the event loop, so a moving pointer cannot
  stall it.
- `wink_advert` GET for a missing advert now answers with its own tag (`GONE`), so a
  reader's mailbox filter (`is_answer`) never leaves it waiting.
- Test 54 swatches: the hits resolve at every size (host test
  `every_picture_swatch_is_clickable_at_its_centre`). The targets are bigger now, and a
  pick reloads the account from Files before saving. On the x17, `hw settings.account`
  showed no lines at all, not even the `loaded=` line logged on opening the pane, so the
  log or the build on the machine needs checking next.

## Test 55: the tunnel failed on the x17

- The x17 log showed `add=start`, `heard=1 tunnel=cable.ua5v.com`, then `failed=tunnel`.
  The phone was heard and its advert decrypted, but the connection to Google's relay
  closed before a 101 was read.
- The handshake no longer sends an Origin header. The Mac tool, proven with the
  phone, sent none, and Chrome's hybrid client sends none either.
- A close during the handshake now logs
  `[settings.wink] tunnel error=<kind> bytes=<n> status=<http> ms=<t>`. The card names
  the reason (no network for Tatami, relay certificate, and so on) under its help line.
- Close now sits inside the card, above the lower band.

## Test 56: the tunnel still failed; say where

Test 56 heard the phone and then logged only `failed=tunnel`: an error the card had no
words for (most likely `Failed`, which several setup steps share). Now the line says the
stage it broke in (up, resolve, connect, tls, send, done) with the error, bytes and status
(`[settings.wink] tunnel=fail stage=… why=…`), and the card's reason names the stage too.
`Duplex::stage()` is new in sex-app for that. The tunnel also answers the relay's pings
(tungstenite did that for the Mac proof; we did not), and logs a close code, the Noise
result and why Files refused a passkey, so the next capture pins any later step as well.

The likely cause: Whorl's `fetch https://cable.ua5v.com/` worked from the same x17 (404,
as expected), but Whorl asks for an IPv4 address only. Tatami's `Duplex` asks for all
addresses, IPv6 first, and when Network refused the IPv6 connect outright (no route) it
gave up with `Failed` instead of trying the IPv4 one; only a slow or failed connection
moved on. Now a refused connect moves on to the next address too (`[net.connect.next]`).
