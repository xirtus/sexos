# Sexport: SexOS runs the shared Sexport (switch-over)

2026-12-05. `apps/sexport` is now the thin SexOS platform under Sexport's own
repository (github.com/xirtus/sexport, pinned by commit `d1b17dc0`). That repository
holds the portable core and the Weft window. Its `Platform` trait is what SexOS fills
in. The old in-tree copy (S0, PR #1074) is gone: library, catalog, mods, library
features, cloud saves, sync, Steam/Epic libraries and Big Picture all come from there.

- Root `[patch."https://github.com/Xaebia/sexos"]` maps the SexOS crates Sexport uses
  (weft, sex-archive, sex-fetch) to this tree, so nothing is fetched from GitHub twice.
- Network: `net::Request` (GET/PUT, body, content type) through `sex_app::net::Exchange`.
  Keys never reach Sexport. A request that needs one is started with
  `Exchange::start_secret`. It names the keychain entry, and the network service fills
  it: `Bearer {{secret github.com}}`, `Basic {{secret HOST base64}}` (WebDAV), plain
  `apikey`, or `?key={{secret%20steampowered.com}}` in the address (Steam).
- leeloo-keychain `fill` accepts the `%20` spelling, because the request line carries
  the address's space as `%20`.
- Cloud saves: `seal`/`open` through `sex_app::keychain` (Sexport's own folder, its
  own keychain key).
- Trousseau item `sexport` = `/data/sexport/sync.txt`, so Passport carries the library
  to the person's other computers (skipped past ITEM_MAX, 16 KiB).
- CI builds the host binary (`cargo build -p sexport --no-default-features`). Sexport's
  tests run in its own repository.

Follow-ups: full screen and controllers once PR #1076 merges (`Platform::fullscreen` →
app_fullscreen, `sex_app::pad` → `Driver::pad`). x17 proof owed: graft a port, play it,
seal a save to a GitHub store, and a Steam library refresh with a keychain key.
