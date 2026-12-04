# Megawave port: sexusb counts unsynced writes per disk (live path)

2026-12-04. From Gemini's `backup/megawave/integrated` (`d90a395b3`), servers
phase. Builds on the sexusb helper modules. Branch only, no PR yet; it needs
an x17 proof.

One behaviour: `SafeEjectGuard` counts successful writes per mounted disk
since the last successful SYNCHRONIZE CACHE. When a disk is unplugged with
any unsynced writes, the log shows
`[sexusb.storage.unplug.unsynced] disk=.. port=.. writes=..`. I/O is not
blocked or changed.

Changed from Gemini's wiring: it was keyed by the root-port number, which is
not unique across the two xHCI controllers or behind hubs, so it is keyed by
disk slot instead. Its "surprise_removal/clean_eject" log lines were dropped,
because no eject request path exists yet and every unplug counted as a
surprise.

x17 check: copy a file to a USB stick and pull it without syncing. One
`unplug.unsynced` line should appear. After a sync (or unmount) the pull
should log nothing extra. Reads and writes should behave as before.
