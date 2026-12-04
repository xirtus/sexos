# 2026-12-04 Leeloo keychain: one store of keys for every app, values never in apps

Andreas asked for Leeloo integration as part of Sexport: a Nexus Mods API key and the
key behind encrypted cloud saves come from the Leeloo keychain (agreed 2026-11-29:
the vault belongs to Leeloo, kept on the device; Passport holds only an end-to-end
encrypted copy).

- New crate `crates/leeloo-keychain` (no_std, "GPL-2.0-or-later OR MIT"):
  - entries `{name, kind, hosts, programs, note, value, created, last_used}`;
  - host patterns (`api.github.com`, `*.stripe.com`; never `*.com` or `*`);
  - `fill`: replaces `{{secret NAME}}`, refuses other names or none;
  - values must be printable with no line breaks, so a value cannot add headers;
  - the store's binary form (at most 16 KiB, so it fits one Trousseau item);
  - per-program sealing keys, `HMAC(master, program)`;
  - chunked XChaCha20-Poly1305 sealed files (`LKSEAL01`, 64 KiB pieces, last-piece
    flag), so cutting, reordering or splicing a file is caught.
- ABI: `sex_config::keychain`, Files op `0x2C1`, reply tag 0xCB. Verbs:
  - PUT (staged, no reply), STATE, LIST, AUTHORIZE, SEAL, OPEN, STEP;
  - ADD, PRUNE and USES are Settings (`tatami`) only.
- LIST writes names, kinds, hosts and notes to `.keychain.list` in the caller's own
  folder. Values are never listed.
- AUTHORIZE(flow, name): Files checks that the program (the folder Files bound the run
  to) is one the entry names. It then sends the network service a one-use grant
  `{owner pd/task, flow, hosts, name, value}`, good for 30 s.
  - The grant goes on Files' new route to the network service (`NET_SLOT` 1020, op
    `0x2CF`). The words are sent but never answered, so Files never waits on the
    network service.
  - The use is logged in `/system/keychain/uses` (last 200).
- Network service: `web::SEND_SECRET` (kind 23).
  - On the caller's own TLS flow, the request head (at most 1 KiB) is filled only
    when the flow's TLS host (the name its certificate was checked against, now kept
    on the slot) matches the grant's hosts.
  - The head is sent whole or not at all, and the grant is forgotten.
  - Grants end with the program's run. `Session::send_room` added.
- SEAL/OPEN: paths inside the caller's own folder only (no `..`, no absolute paths).
  - STEP moves 1 MiB per call, so Files keeps serving others.
  - A failed OPEN removes its output.
  - The master key is made on first use and saved before anything is sealed.
- Store: `/system/keychain/store` (beside `/system/password` and the trousseau key;
  programs cannot reach `/system`). It is a new Trousseau item (`keychain`), so a
  restore with the 24-word phrase brings the keys and the cloud-save master key back.
- sex-app:
  - `keychain::{count, list, authorize, seal, open, add, prune}`;
  - `net::Exchange::start_secret(…, name)` authorizes the flow and sends the head with
    SEND_SECRET;
  - `net::Error::Keychain` (sex-std maps it to EACCES).
- Kernel: one route (Files → network service) in `init.rs`. It cannot be avoided
  without either passing values through an app or Shell, or giving the network service
  a route into Files (which would make a cycle).
- Tests:
  - `cargo test -p leeloo-keychain` (6 tests);
  - `cargo test -p sex-config --features keychain` (8 server tests with a fake Files);
  - both are added to the Multipass CI step.

Follow-ups:
- Settings Keychain page (add, change and prune entries, the use log; confirm with
  passkey or Wink).
- Sexport's SexOS build uses `start_secret` for Nexus.
- First-use consent prompts (Keyholder flow).
- Wrap the store under the home key when the home is encrypted.
- x17 proof: an authorized Nexus request and a sealed save round trip.

Update (same PR): Settings > Users & Accounts > Keychain card.
- Lists the entries (name, kind, sites, apps; never values), each with Prune.
- An Add form: Name, a kind button (API key, Token, Password), Sites, Apps, and the Key
  masked as dots, with Ctrl+V pasting its first line.
- The latest three uses. The typed key is wiped once added or on failure.
- sex-app adds `keychain::list_all` and `keychain::uses`.
- Test: `keychain_card_has_every_field_and_prune_and_never_draws_the_key`;
  `TATAMI_SNAP_DIR` dumps `accounts-keychain`.
- Still to come: confirming with passkey or Wink before ADD/PRUNE.

Update: `{{secret NAME base64}}` fills the value in base64, for HTTP Basic sign-ins
(`authorization: Basic {{secret nas.lan base64}}` with the value `user:password`);
Sexport's WebDAV cloud saves use it.
