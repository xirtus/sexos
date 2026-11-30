# 2026-11-29 Back up and restore a computer's setup through Leeloo Passport (Trousseau)

Andreas: "all the stuff like wifi tether account app pins etc should go in the leeloo
multipass passport". A wipe used to lose `/data/wifi.conf`, the tether files and
the account.

- New crate `crates/leeloo-trousseau` (no_std, "GPL-2.0-or-later OR MIT"):
  - a 256-bit key, kept by its owner as a 24-word BIP-39 phrase (English list from the
    CC0 `bip39` crate) with its checksum;
  - `seal`/`open`: `LTROUS01 | key id | created | nonce | XChaCha20-Poly1305(items)`,
    with the header as associated data;
  - `Key::id` and `access_token`, both from HKDF-SHA256.
- ABI: `sex_config::trousseau`, Files op `0x2D6`, reply tag 0xC9, Settings only. Verbs:
  STATE, MAKE_KEY, WORD, CONFIRM, SEAL, ACCESS, PUT_WORD, RESTORE, PHRASE_ACCESS.
  - Files keeps the key in `/system/trousseau/key` and the state in `/system/trousseau/state`.
  - The bundle holds settings, password, account order and records, wifi, tether.conf,
    tether's own tether.cfg (host and PIN), and dotfiles. Restore writes back only those
    paths.
  - Restoring tether.cfg keeps host, PIN and agent but resets `capability=` to Observe (0),
    so a new computer never comes back at Dev or Full Control (OTA thread's ask).
  - Files puts the sealed bundle in Tatami's own folder (`/data/tatami/trousseau.ltr`).
  - Caps: 16 KiB per item and a 64 KiB bundle, read through a static buffer.
- Tatami, Users & Accounts: a "Backup & Restore • Leeloo Passport" card.
  - Set Up Backup makes the key and shows the 24 words. They stay highlighted until the
    owner presses "I Wrote It Down".
  - Back Up Now seals and PUTs to `https://passport.xirtus.com/v1/trousseau/<id>` with
    the token.
  - Restore takes the typed phrase, GETs from Passport (or uses a local trousseau.ltr),
    then asks Files to RESTORE; Reboot finishes it.
- Passport side: xirtus/leeloo-multipass PR #2 (routes and migration 002). It is
  **not deployed**; deploying needs Andreas's OK. Until it's live, Back Up Now still
  saves `trousseau.ltr` locally and says so.
- Logs: `[files.trousseau]` (never the words or the token), `[settings.backup]`,
  `[settings.restore]`.
- Next: offer restore in the setup assistant, keep the phrase on the phone (Wink PRF),
  back up automatically after changes, add Bluetooth pairings.
