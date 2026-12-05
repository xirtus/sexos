# 2026-12-05 Wink: sign in with your phone on the lock screen

Thread "Sign in with your phone on the lock screen". Branch claude/project-thread-754ai2.

## What changed
- Lock screen (Boudoir card) gets a "Sign In with Phone..." button. It opens a Leeloo sheet (navy card, gold double frame, square-Kufic bands, "LEELOO MULTIPASS", "W I N K") with the FIDO:/ code on ivory, a countdown to the next code, "Use Password" and "Try Again".
- New hidden helper program `wink` (apps/wink, std): it makes the offer, waits for the phone's Bluetooth advert, opens the tunnel (IPv4 first, TLS, WebSocket without Origin), runs the CTAP 2.2 hybrid handshake, sends GetAssertion with an empty allow list, always sends the shutdown frame and lets the phone hang up. Only the Shell may start it.
- Shell (lock_wink.rs) runs the helper, fetches a fresh challenge from Files, encodes the QR (Display has no heap) and hands the signed answer to Files SIGN_IN.
- Setup account card: "Add Phone..." button opens the same Add Phone sheet as Settings; once added it says to pick Sign In with Phone on the lock screen.

## ABI (named)
- sex_pdx::wink_lock: OP_WINK 0x2C4 (helper <-> Shell), OP_LOCK_WINK 0x2C3 (Shell -> Display, caller must be the Shell PD).
- sex_config::account status HOME_LOCKED = 7: phone sign-in verified but the encrypted home is still locked (needs PRF, later step).
- Program name "wink" reserved in sexfiles packages; it may read Wink adverts.

## Tests
- sex-pdx --test wink_lock (7), cargo test -p wink (4, full sign-in against the software phone, declined, no passkey, silent phone, QR paint matches qr_art), settings host gate. Added to the CI Multipass step.

## Owed
- x17 proof with Andreas's phone (via the OTA thread). PRF unlock of an encrypted home is a later step.
