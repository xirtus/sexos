# SexOS font-store fork

Source: `storytold/craft-libs`, commit
`762a06a4c6b48b522b7d4de84a87917ef90265e6`, `crates/font-store`.
License: MIT OR Apache-2.0 (license texts included here).

This copy keeps the upstream font catalog, bundled index, verification, local
font storage, and host HTTP behavior. On the Hermit target, it substitutes
`http_offline.rs` and excludes `ureq`. Assuit has no network grant for remote
font downloads, so the offline client returns an explicit error. This also
keeps `rustls` and `ring` out of the SexOS program build.

The manifest uses explicit metadata and dependencies because it is not a
member of the upstream workspace. Keep all other source changes upstream first.
