# 2026-11-29: Wink, phone sign-in by QR code (Leeloo Multipass login, stage 1)

Goal (Andreas): Leeloo Multipass becomes the account and login system for SexOS and any
OS that wants it, with Apple-style sign-in and login by scanning a QR code with your
phone. Plan: https://claude.ai/artifact/47YTrzpvTZ6mAbs8rBNBbd (stages 1 to 6).
Passport: https://passport.xirtus.com/ (passkey RP ID `passport.xirtus.com`).

## crates/leeloo-wink (no_std, no I/O, GPL-2.0-or-later OR MIT)
- FIDO CTAP 2.2 hybrid transport, the computer's side: `hybrid::QrOffer` makes the
  `FIDO:/` code (compressed P-256 identity, 16-byte one-time secret, CBOR as digits),
  `match_advert` opens the phone's 20-byte Bluetooth advert (AES-256 block + 4-byte
  HMAC; only the phone that read this code, within the 120 s lifetime),
  `connect_url` names the tunnel (`wss://cable.ua5v.com/cable/connect/<routing>/<tunnel>`,
  hashed domains for numbers >= 256), `start_handshake` runs Noise `KNpsk0_P256_AESGCM_SHA256`
  (`noise::Initiator`); `noise::Crypter` frames (32-byte padding, counter nonces);
  `PostHandshake` (getInfo, both old paddings), `ctap_frame`/`split_frame`.
- CTAP2 `GetAssertion` (with the `prf` extension) and `MakeCredential` (rk, uv, ES256 or
  EdDSA, PRF on), replies, getInfo. `webauthn`: client data JSON, authenticator data,
  COSE keys, `verify_assertion` (credential known, RP hash, UP+UV required, signature
  over authData || clientDataHash, counter must rise when kept), `parse_attestation`.
- `qr`: QR Code Model 2 encoder, versions 1-40, L/M/Q/H, numeric/alphanumeric/byte
  segments, automatic mask; `qr::fido_code` draws the sign-in code at Quartile or better
  (room for the lips logo). `examples/wink_qr.rs` writes a PBM.
- `phone` (feature `software-phone`): a software passkey phone for tests and the coming
  QEMU gate.
- Byte formats follow Chromium device/fido/cable (BSD); goldens from its tests (digits
  "16736865", hashed tunnel domain 266 = cable.wufkweyy3uaxb.com), RFC 5869 HKDF,
  RFC 8032 Ed25519, RFC 8949 CBOR, ISO 18004 capacities, Thonky's HELLO WORLD ECC.

## Proof
- `cargo test -p leeloo-wink` (CI step with shibari/sex-multipass): 17 unit tests + 5
  whole flows (add a phone, sign in twice with a stable PRF value, declined approval,
  stranger phone, wrong challenge, wrong RP, counter replay, relayed QR).
- QR codes from `wink_qr` (FIDO code v7-Q, versions 1 to 12, all levels, numeric, byte,
  UTF-8) decode with OpenCV's QRCodeDetector, an independent reader.
- Builds for x86_64-unknown-none with `--cfg aes_force_soft --cfg polyval_force_soft`.
- Not yet proven against a real phone: that is stage 3 (lock screen, Cufflinks advert
  scan, tunnel over sexnet), on the x17 with Andreas's phone before merge of that stage.

No kernel change, no ABI change, no new op numbers.
