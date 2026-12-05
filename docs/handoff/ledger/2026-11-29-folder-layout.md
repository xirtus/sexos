# Folder layout: one list of places (step 1)

Andreas picked the folder layout on 2026-11-29: plain names plus `Dresser`.
Roots: `/Home/<person>`, `/Apps`, `/System`, `/Machine`, `/Shared`, `/Drives`;
each app's drawer is `~/Dresser/<app>/{Settings,Saved,Grants,Drafts,Cache}`.

Step 1 adds `sex_pdx::places`: the roots, home folders, drawer parts, path helpers
(`join`, `home`, `drawer`) and the `LEGACY` map from today's paths (`/data/<app>`,
`/Inbox`, `/system/fonts`, `/media`, ...) to their new places, with `modern()` to
translate. Nothing uses it yet; no behaviour changes.

Next: Files moves each old path once and aliases the old names for one release
(step 2), safe Save and remembered picks (step 3), per-person home volumes
(step 4, with Leeloo accounts), the `sex-libc` path table for ports (step 5).
Step 2 moves real files, so it waits for the sexfs overwrite fix (#909).

## Step 2a: the person's folders move into /Home (same branch)

- `servers/sexfiles/src/layout.rs` + `layout_core.rs`: between requests, once the store
  has healed (#909) and an account exists, Files moves `/Desktop`, `/Documents`,
  `/Downloads`, `/Inbox`, `/Music`, `/Pictures`, `/Videos` and `/recordings`
  (to `Videos/Recordings`) into `/Home/<handle>` in one transaction, makes the home's
  standard folders, `/Machine/Settings` and `/Shared`, and writes the marker
  `/Machine/Settings/layout` (the home path). A folder whose new place exists is merged
  entry by entry; whatever could not move (a name already taken, since sexfs `rename`
  would replace a file) goes, still in its old folder, to `<new folder>/Older copies`
  (`Older copies 2`, ... if taken), so the alias never hides a file. Serial: `[files.layout.moved]`, `[files.layout.merged]`,
  `[files.layout.done]`, `[files.layout.ready]` on later boots, `[files.layout.failed]`
  (rolled back, retried next boot).
- After the move every request's path is aliased: `/Documents/a.pdf` is served from
  `/Home/<handle>/Documents/a.pdf`, both halves of a rename too. PREPARE is untouched.
- Organizer: `sex_organize::split_home`; ingress folders and built-in destinations are
  spelled inside the home, so `/Home/<h>/Inbox/a.pdf` files to `/Home/<h>/Documents`.
  A source outside any home (`/data/<app>/Downloads`) files into the migrated home too,
  so the root `/Music` is never made again.
  Destinations under `Dresser`, `Apps`, `/Machine`, `/System`, `/Drives` are refused.
- Host test: `cargo test -p sexfs --test layout_migration` runs `layout_core.rs` on a
  RAM disk (whole-folder move, merge without replacing, remount, aliases).
- No account (fresh install before setup, most QEMU gates): nothing moves.
