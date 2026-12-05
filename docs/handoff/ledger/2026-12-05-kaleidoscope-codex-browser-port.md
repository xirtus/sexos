# Kaleidoscope: Codex's browser branch ported onto master (2026-12-05)

Source: `codex/kaleido-browser-integration` (tip f7ee641f, base 40fcf060), which
lived only on the Mac. Backup bundle: project files `backups/codex-kaleido-2026-12-05.bundle`.

Ported: the 52 browser commits (apps/web, sex-web, sex-html, sex-js, sex-media,
sex-fetch, sex-canvas), the network commits they need (e3e87c8e, 19702f9b,
05eda897, 2bb2f405: exchange phases and timing) and two shader fixes (ef2fe9d0,
5a74720b). Not ported: kernel, Shell and other non-browser changes of that branch.
Skipped 8ea8420b (master already has the same change).

What it brings: native YouTube views with in-page playback
(`apps/web/src/watch_{data,playback,network,ui}.rs`), timer callbacks that yield to
media and input, styled pages painted before parser scripts run, abandoned network
exchanges cancelled, workers, layout pacing (`LayoutPacing`).

Merged with the same day's Stop, address-bar and match-index work: `stop_asked` is
checked in `http_pending_from` and in the prefetch loop.

Checks: `cargo check` of `apps/web` for the SexOS target; `cargo test -p sex-html
-p sex-web -p sex-js -p sex-gl -p sex-canvas -p sex-fetch -p sex-media` on the host
(SEXJS_NATIVE=1). x17 proof owed.
