# Leeloo keychain (one secrets store for every app and agent)

Status: proposal from the Vegavis thread, 2026-11-29. Andreas agreed: the secrets
vault belongs to Leeloo, kept on the device, with Passport holding only an
encrypted sync copy. It replaces Vegavis's own `secrets.json`.

## Where things live

| place | holds | can read values |
|---|---|---|
| Leeloo Multipass on the device | the keychain (master copy), sealed with the device key | the keychain service only |
| Collar | who may use which entry, for which hosts, until when (grants) | no |
| Leeloo Passport (opt-in sync) | the keychain encrypted on the device, plus its version | no (end-to-end encrypted) |

Passport stays small on purpose: only small encrypted records (keys, keychain,
recovery shares, the device list). Files, chats and models never go to Passport; they
sync between the person's own devices or to storage the person chooses.

## Entry

`{ name, kind (api_key | password | token | card), hosts: ["api.github.com", "*.stripe.com"], value, note, created, last_used }`

Names are what agents see (`GITHUB_TOKEN`); values never leave the keychain service
except into the outgoing request.

## Interface (IPC to the keychain service, brokered by Collar)

- `list(app)`: names, kinds, hosts and notes the app may use; never values.
- `fill(app, request_bytes, host)`: replaces `{{secret NAME}}` in an outgoing request
  for a host the entry allows, and returns the bytes for the network service to send
  (or sends them itself, so the app never holds the filled request). Each use is
  logged with app, name, host and time.
- `redact(app, answer_bytes)`: takes any echoed value back out.
- `add/update/prune(name, ...)`: only from Tatami's Keychain page or an app's own
  "Save to keychain" prompt, which the person confirms with a passkey.
- Grants: first use of an entry by an app asks the person (Keyholder flow): once,
  for this chat or task, or until a date. Spending entries (kind `card`) always ask,
  with the amount and the merchant.

## Vegavis side

Nothing the model sees changes: it writes `{{secret NAME}}` and calls `list_secrets`.
`apps/vegavis/src/net.rs http()` calls `fill`/`redact` instead of vegavis-core
`vault`, and Settings > Secrets opens the Tatami Keychain page. Until the service
exists, Vegavis keeps its local vault and imports it once on first run.

## Kaleidoscope

The browser's password autofill uses the same keychain (kind `password`). Agent
control never sees password values (KALEIDOSCOPE_AGENT_CONTROL.md).
