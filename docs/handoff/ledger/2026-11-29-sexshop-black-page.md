# 2026-11-29 sexshop black window until hover

Symptom (x17, build 44): sexshop's window is black until the pointer moves over
it, and goes black again later even with the pointer resting on it.

Root cause: sexshop's `Canvas` took `window.pixels()` once at start and painted
into that one page forever. sex-app windows flip between two pages (paint the
back page, show it, the other page becomes the back). So every second frame
sexshop painted the page already on screen and then showed the other page,
which it never painted: black. Each hover redraw flipped between its frame and
black, which looked like "paints on hover". Startup draws twice (first frame,
then Shell's size event), so it opened on the black page.

Fix: `View::render` fetches `window.pixels()` at the start of every frame (as
Quil does). Display and Shell are not involved; other apps fetch the page per
frame already. The graft rename (#897) only changes labels and is unrelated.

## Add repositories from the sexshop window (same PR)

Andreas: adding a third-party repository should be a working GUI, not Spindle only.
sexshop's Repositories page now has an "Add a Repository" form (name, address,
publisher key; missing or wrong fields turn red with the reason). Add asks
"Trust the publisher of NAME?" with the address and the key in groups of 8, and
only "Trust and Add" sends `package::REPO_ADD`, then refreshes catalogs.

Files: the system sexshop (`binding.system` and `/data/sexshop`, now in
`packages::RESERVED` so no package can replace it) may do what a `+pkg` run may
without the token, plus REPO_ADD. Launcher-started sexshop could not graft at all
before (no `+pkg`). TRUST, CONSENT and ROLLBACK stay Spindle's; other copies of the
store (`run store`) are still refused (`store_gate.py` checks that).
When Keyholders/Collar land, REPO_ADD becomes a Keyholder-approved grant.
