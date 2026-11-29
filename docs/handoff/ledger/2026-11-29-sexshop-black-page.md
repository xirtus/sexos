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
