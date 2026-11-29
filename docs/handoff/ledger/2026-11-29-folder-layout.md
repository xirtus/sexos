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
