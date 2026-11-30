# Leeloo keychain (one secrets store for every app and agent)

Status: agreed 2026-11-29; the Leeloo thread builds it after Wink sign-in at the lock screen. Andreas agreed: the secrets
vault belongs to Leeloo, kept on the device, with Passport holding only an
encrypted sync copy. It replaces Vegavis's own `secrets.json`.

## Where things live

| place | holds | can read values |
|---|---|---|
| Leeloo Multipass on the device (Files, beside the account store, sealed like the encrypted home) | the keychain (master copy) | the keychain service only |
| Collar | who may use which entry, for which hosts, until when (grants) | no |
| Leeloo Passport (opt-in sync) | one more small record in the Trousseau backup (#906); no new endpoint | no (end-to-end encrypted) |

Passport stays small on purpose: only small encrypted records (keys, keychain,
recovery shares, the device list). Files, chats and models never go to Passport; they
sync between the person's own devices or to storage the person chooses.

## Entry

`{ name, kind (api_key | password | token | card), hosts: ["api.github.com", "*.stripe.com"], value, note, created, last_used }`

Names are what agents see (`GITHUB_TOKEN`); values never leave the keychain service
except into the outgoing request.

## Interface: `sex_pdx::keychain` (op 0x2DC, to be confirmed by the Leeloo thread)

- `LIST(app)`: names, kinds, hosts and notes the app may use; never values.
- `FILL_SEND(app, request_bytes, host)`: fills `{{secret NAME}}` for a host the entry
  allows and hands the bytes straight to the network service; no app ever holds a
  filled request. The answer comes back already redacted (redaction is internal).
- `ADD / UPDATE / PRUNE`: only from Tatami's Keychain page, confirmed with the passkey
  or Wink. An app's "Save to keychain" asks Tatami to show that prompt.
- `USES`: the log of every use (app, name, host, time).
- Grants: first use of an entry by an app asks the person (Keyholder flow): once,
  for this chat or task, or until a date. Card entries always ask, with amount and merchant.

## Vegavis side

Nothing the model sees changes: it writes `{{secret NAME}}` and calls `list_secrets`.
`apps/vegavis/src/net.rs http()` calls `FILL_SEND` instead of vegavis-core `vault`, and Settings > Secrets opens the Tatami Keychain page. Until the service
exists, Vegavis keeps its local vault and imports it once on first run.

## Kaleidoscope

The browser's password autofill uses the same keychain (kind `password`). Agent
control never sees password values (KALEIDOSCOPE_AGENT_CONTROL.md).
