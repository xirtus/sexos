# Kaleidoscope: downloads you can pause, resume and retry; Site Settings (Codex #820, redone)

3-way merged Codex's #820 Kaleidoscope work onto today's apps/web and sex-web. Master's
megawave changes are kept: selftest, agent, HTTP cache, the CORS credentials check,
"Grafted" wording, and chrome in sex-web/chrome.rs.

- Downloads (download.rs, sex-web download_{history,pause,promotion,resume}):
  - Failed downloads get a retry link. Esc cancels a download and offers a retry.
  - Ctrl+Shift+J pauses and resumes a download on the same connection
    (sex_app Exchange::resume_after_pause leaves out the paused time).
  - A download that breaks off resumes with Range/If-Range against a strong ETag.
  - The hidden part file is synced before it gets its name.
  - Download history is kept between runs, but never addresses from private tabs.
    Ctrl+Alt+J clears it, and rows can be removed one at a time.
- Site Settings (about:site, site_settings.rs, sex-web site_data and site_scripts):
  - Counts this site's cookies and storage, and clears either one or both.
  - Ctrl+Shift+Y allows or blocks JavaScript for this exact origin, and the choice is saved.
  - It is reached through Ctrl+Shift+E, and now also through the browser menu
    (Site Settings…, Downloads).
- Profile, session and per-site Shields saves are staged and synced, with a previous copy
  kept (state_file.rs).
- Private tabs: content-bearing serial records stop for the rest of the run once a
  private tab opens (web_record!, private_diagnostics).
- sex-fetch: count_site and clear_site use the same host-only scope as sending.
- Reader view improvements, and the about:shortcuts reference page.

Left out (each needs its own slice):
- Password save and fill through Chastity. It spans Shell (autofill route), sex-app
  SaveClient, sex-pdx, chastity-core save_login, Chastity UI and the sex-js autofill
  event.
- Theme tokens for the browser chrome (master's chrome moved to sex-web/chrome.rs).
