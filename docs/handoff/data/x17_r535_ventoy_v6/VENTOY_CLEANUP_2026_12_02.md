# Ventoy x17 cleanup, 2026-12-02

External Samsung Type-C Ventoy data partition `/dev/sdb1`, PARTUUID `a1f12885-01`, exFAT UUID `4E21-0000`.

Removed the obsolete custom `x17-auto-garuda-nouveau-6.19.6-v2.iso` (4,728,422,400 bytes) and its 104-byte `.sha256sum` sidecar after independently checking both the Ventoy ISO and its retained local copy at `work/garuda-next/x17-auto-garuda-nouveau-6.19.6-v2.iso`. Both matched SHA-256 `d9df0dfb4d067f110bda721ed90ca4ce1d68a2c927d35230a4be4600e5a17c39`.

Retained `x17-nouveau-r535-v5-AUTO-6.13.8.iso` as the proven R535 startup fallback while v6 is under construction. Retained the v4/v5 capture receipts on Ventoy as original exported evidence. Stock Artix, stock Garuda, SexOS, and Void recovery images were not changed. Neither internal SexOS partition was mounted or written.

After the v6 no-GPU QEMU rehearsal passed, staged `x17-nouveau-r535-v6-AUTO-copy-6.13.8.iso`, SHA-256 `a53f6e2b8987fb51632eaeadb060ab69e175e780dc927310d9d35d1f744763de`. Its Ventoy copy matched after write and after remounting read-only. The current custom x17 menu has only v5 AUTO and v6 AUTO copy.
