# 2026-11-29: Accounts in Files and the new sign-in card (Leeloo Multipass login, stage 2b)

Plan: https://claude.ai/artifact/47YTrzpvTZ6mAbs8rBNBbd. Follows 2026-11-29-leeloo-wink.md.

## What changed
- `sex_config::account` (new, op 0x2DB to Files): INFO (is there an account, name
  length, password / phone / 2-step), NAME in 6-byte pieces, and PUT + SET_NAME for
  Settings only. Accounts are `leeloo_accounts::Account` records in
  `/system/accounts/<id hex>` with the order in `/system/accounts/order`. Nothing is
  created until Settings names the account (the first one is a Keyholder); setup never
  fills it in. The password stays in `/system/password` for now. Host tests:
  `cargo test -p sex-config --features accounts`.
- Files: `account_store.rs` serves it (`[files.account] caller= verb= status=`);
  `password_store::random16` and `is_set` shared.
- `sex_pdx::screen_state::OP_LOCK_NAME` (new, 0x2DC, Shell -> Display): the card's name
  in two 16-byte messages. Display logs `[display.lock.name] len=`.
- Shell `lock.rs`: after STATE it asks INFO, then the name, one answer at a time (Files
  keeps one unsent reply per caller), and sends it to Display (`[shell.lock.name]`).
  Enter pressed while any answer is on its way now waits for it (`enter_waiting`), so a
  STATE "OK" can never be read as a CHECK "OK" (that race existed before this change).
- Display `lock_screen.rs`: the macOS-style card with our brand: lips above a round
  avatar (initial from the name in a large Geist SemiBold, or a silhouette), the name
  (or "Locked"), a frosted pill field with one dot per character and an Enter arrow,
  and the same say lines. `glyphs::sized_width/sized_coverage` draw text at any size.
  Serial lines `[display.screen]`, `[shell.lock]`, `[shell.lock.check]` unchanged.
- leeloo-wink: feature `crypto` (default) gates the tunnel, Noise and signature checks;
  without it the crate still has CBOR, CTAP messages, passkey records and QR. Files uses
  leeloo-accounts with `default-features = false` (no p256/AES in Files).
- leeloo-accounts roles renamed to keyholder / person / guest (users-and-rights design:
  no root; Keyholders approve scoped grants).
- No ABI hash inputs changed.

## Proof
- Host: leeloo-wink 17 + 5, leeloo-accounts 11 (also without default features),
  sex-config 14 with `accounts`, sex-pdx `--test lock_name`, settings_host_gate.sh PASS.
- OS target: `cargo check` of sexdisplay, silk-shell and sexfiles for x86_64-sex.json.
- Card rendered on the host with Display's own lock_screen.rs and glyphs.rs (1600x1000
  at scale 1, 3840x2400 at scale 2).
- x17: to be proven over the tether before merge (x17 PROVE-BEFORE-MERGE).
