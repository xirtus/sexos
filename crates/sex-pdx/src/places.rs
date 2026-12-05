//! The SexOS folder layout, in one place (design: "SexOS folder layout", decided
//! 2026-11-29: plain names plus `Dresser`).
//!
//! Six roots hold everything a person browses:
//!
//! | Root       | Holds                                                         |
//! |------------|---------------------------------------------------------------|
//! | `/Home`    | one folder per person, each its own encrypted volume          |
//! | `/Apps`    | grafted app bundles, read-only                                |
//! | `/System`  | the running boot slot: programs, fonts, icons, sounds         |
//! | `/Machine` | machine-wide state: accounts, homes, Collar, services, diary  |
//! | `/Shared`  | files every person on this computer can see                   |
//! | `/Drives`  | sticks, other systems' disks, phones, network shares          |
//!
//! Inside a home, each app keeps its own drawer at `Dresser/<app>`, split into
//! [`SETTINGS`], [`SAVED`], [`GRANTS`], [`DRAFTS`] and [`CACHE`].
//!
//! Paths are names only: what a program may touch is decided by grants, never by
//! where a file sits. Nothing here grants anything.
//!
//! [`LEGACY`] maps the paths used before this layout to their new homes. Files moves
//! each one once and keeps the old name working as an alias for one release.

/// Each person's home folder, `/Home/<person>`.
pub const HOME: &[u8] = b"/Home";
/// Grafted apps for everyone, `/Apps/<App>`.
pub const APPS: &[u8] = b"/Apps";
/// The running boot slot, read-only; replaced whole by an update or a hotswap.
pub const SYSTEM: &[u8] = b"/System";
/// Machine-wide state that changes: accounts, homes, Collar rules, services, diary.
pub const MACHINE: &[u8] = b"/Machine";
/// Files every person on this computer can see and change.
pub const SHARED: &[u8] = b"/Shared";
/// Removable and foreign drives (was `/media`).
pub const DRIVES: &[u8] = b"/Drives";

/// The six roots, in the order Loom lists them.
pub const ROOTS: [&[u8]; 6] = [HOME, APPS, SYSTEM, MACHINE, SHARED, DRIVES];

/// Folders inside `/System`.
pub const SYSTEM_PROGRAMS: &[u8] = b"/System/Programs";
pub const SYSTEM_FONTS: &[u8] = b"/System/Fonts";
pub const SYSTEM_ICONS: &[u8] = b"/System/Icons";
pub const SYSTEM_SOUNDS: &[u8] = b"/System/Sounds";
pub const SYSTEM_WALLPAPERS: &[u8] = b"/System/Wallpapers";

/// Folders inside `/Machine`.
pub const MACHINE_ACCOUNTS: &[u8] = b"/Machine/Accounts";
/// Each person's encrypted home volume, `<account id>.sexcrypt`.
pub const MACHINE_HOMES: &[u8] = b"/Machine/Homes";
pub const MACHINE_COLLAR: &[u8] = b"/Machine/Collar";
/// State of system services (Wi-Fi networks, Tether, Bluetooth bonds), one folder each.
pub const MACHINE_SERVICES: &[u8] = b"/Machine/Services";
pub const MACHINE_SETTINGS: &[u8] = b"/Machine/Settings";
pub const MACHINE_DIARY: &[u8] = b"/Machine/Diary";

/// The folders every home starts with, in the order Loom's sidebar lists them.
pub const HOME_FOLDERS: [&[u8]; 10] = [
    b"Desktop", b"Documents", b"Downloads", b"Music", b"Pictures", b"Videos",
    b"Projects", b"Inbox", b"Apps", b"Dresser",
];
/// The drawer chest inside a home: `Dresser/<app>`.
pub const DRESSER: &[u8] = b"Dresser";

/// Parts of an app's drawer.
pub const SETTINGS: &[u8] = b"Settings";
pub const SAVED: &[u8] = b"Saved";
/// Bookmarks of files the person picked for the app (Open Recent across reboots).
pub const GRANTS: &[u8] = b"Grants";
/// Autosave and crash recovery.
pub const DRAFTS: &[u8] = b"Drafts";
/// Safe to clear at any time.
pub const CACHE: &[u8] = b"Cache";
pub const DRAWER_PARTS: [&[u8]; 5] = [SETTINGS, SAVED, GRANTS, DRAFTS, CACHE];

/// Old path → new path. A new path starting with `~` is inside the first Keyholder's
/// home. Longer prefixes come before the shorter ones they start with.
/// `/home` stays the encrypted volume until each person has their own (build step 4);
/// until then Files does not alias it.
pub const LEGACY: &[(&[u8], &[u8])] = &[
    (b"/system/fonts", SYSTEM_FONTS),
    (b"/system/settings.toml", b"/Machine/Settings/settings.toml"),
    (b"/system/password", b"/Machine/Accounts/password"),
    (b"/system/accounts", MACHINE_ACCOUNTS),
    (b"/system/packages", APPS),
    (b"/data/tether", b"/Machine/Services/tether"),
    (b"/data/wifi.conf", b"/Machine/Services/wifi/wifi.conf"),
    (b"/data", b"~/Dresser"),
    (b"/Inbox", b"~/Inbox"),
    (b"/Documents", b"~/Documents"),
    (b"/Pictures", b"~/Pictures"),
    (b"/Desktop", b"~/Desktop"),
    (b"/Downloads", b"~/Downloads"),
    (b"/recordings", b"~/Videos/Recordings"),
    (b"/home", b"~"),
    (b"/media", DRIVES),
];

/// Writes `parts` joined by `/` after `root` into `out`; `None` when it does not fit or
/// a part is empty, `.`, `..`, or holds a `/` or NUL.
pub fn join(root: &[u8], parts: &[&[u8]], out: &mut [u8]) -> Option<usize> {
    let mut n = root.len();
    out.get_mut(..n)?.copy_from_slice(root);
    for part in parts {
        if part.is_empty() || *part == b"." || *part == b".." || part.iter().any(|b| *b == b'/' || *b == 0) {
            return None;
        }
        *out.get_mut(n)? = b'/';
        out.get_mut(n + 1..n + 1 + part.len())?.copy_from_slice(part);
        n += 1 + part.len();
    }
    Some(n)
}

/// `/Home/<person>`.
pub fn home(person: &[u8], out: &mut [u8]) -> Option<usize> { join(HOME, &[person], out) }

/// `/Home/<person>/Dresser/<app>`: the folder a program sees as `/`.
pub fn drawer(person: &[u8], app: &[u8], out: &mut [u8]) -> Option<usize> {
    join(HOME, &[person, DRESSER, app], out)
}

/// Where an old path lives in the new layout, with `~` replaced by `/Home/<person>`.
/// `None` when the path did not change.
pub fn modern(path: &[u8], person: &[u8], out: &mut [u8]) -> Option<usize> {
    let (old, new) = LEGACY.iter().find(|(old, _)| {
        path.starts_with(old) && (path.len() == old.len() || path[old.len()] == b'/')
    })?;
    let rest = &path[old.len()..];
    let mut n = match new.strip_prefix(b"~") {
        Some(tail) => {
            let h = home(person, out)?;
            out.get_mut(h..h + tail.len())?.copy_from_slice(tail);
            h + tail.len()
        }
        None => {
            out.get_mut(..new.len())?.copy_from_slice(new);
            new.len()
        }
    };
    out.get_mut(n..n + rest.len())?.copy_from_slice(rest);
    n += rest.len();
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(f: impl FnOnce(&mut [u8]) -> Option<usize>) -> Option<alloc_free::Buf> {
        let mut b = [0u8; 128];
        f(&mut b).map(|n| alloc_free::Buf(b, n))
    }
    mod alloc_free {
        pub struct Buf(pub [u8; 128], pub usize);
        impl core::fmt::Debug for Buf {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                write!(f, "{}", core::str::from_utf8(&self.0[..self.1]).unwrap())
            }
        }
        impl PartialEq<&str> for Buf {
            fn eq(&self, o: &&str) -> bool { &self.0[..self.1] == o.as_bytes() }
        }
    }

    #[test]
    fn drawer_path() {
        assert_eq!(s(|o| drawer(b"andreas", b"moan", o)).unwrap(), "/Home/andreas/Dresser/moan");
        assert!(s(|o| drawer(b"andreas", b"..", o)).is_none());
        assert!(s(|o| drawer(b"a/b", b"moan", o)).is_none());
    }

    #[test]
    fn legacy_paths_move() {
        let m = |p: &str| s(|o| modern(p.as_bytes(), b"andreas", o));
        assert_eq!(m("/data/moan/settings.toml").unwrap(), "/Home/andreas/Dresser/moan/settings.toml");
        assert_eq!(m("/data/tether/pin").unwrap(), "/Machine/Services/tether/pin");
        assert_eq!(m("/Documents/a.pdf").unwrap(), "/Home/andreas/Documents/a.pdf");
        assert_eq!(m("/home").unwrap(), "/Home/andreas");
        assert_eq!(m("/media/Ventoy/x").unwrap(), "/Drives/Ventoy/x");
        assert_eq!(m("/system/fonts/Geist-Regular.ttf").unwrap(), "/System/Fonts/Geist-Regular.ttf");
        assert!(m("/database").is_none());
        assert!(m("/Home/andreas").is_none());
    }

    #[test]
    fn longer_prefixes_first() {
        for (i, (a, _)) in LEGACY.iter().enumerate() {
            for (b, _) in &LEGACY[i + 1..] {
                assert!(!(b.starts_with(a) && b.get(a.len()) == Some(&b'/')),
                    "{:?} must come after {:?}", core::str::from_utf8(a), core::str::from_utf8(b));
            }
        }
    }
}
