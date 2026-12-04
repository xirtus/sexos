// SPDX-License-Identifier: GPL-3.0-only
//! Calls that start at a directory held by id: they follow the directory through a
//! rename, reach only its contents, and stop working when it is gone.
use sexfs::{Device, Error, Fs, Kind, Memory, Slot, BLOCK, ROOT};

struct Disk(Vec<[u8; BLOCK]>);
impl Device for Disk {
    fn blocks(&self) -> u64 { self.0.len() as u64 }
    fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> Result<(), ()> { *out = self.0[block as usize]; Ok(()) }
    fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> Result<(), ()> { self.0[block as usize] = *data; Ok(()) }
    fn flush(&mut self) -> Result<(), ()> { Ok(()) }
}

fn with_fs(test: impl FnOnce(&mut Fs<'_, Disk>)) {
    let mut cache = [[0; BLOCK]; 16];
    let mut slots = [Slot::EMPTY; 16];
    let mut used = [0; 16];
    let mut pending = [0; 16];
    let mut scratch = [0; BLOCK];
    let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
    let mut fs = Fs::format(Disk(vec![[0; BLOCK]; 1024]), memory).unwrap();
    test(&mut fs);
}

#[test]
fn a_held_directory_follows_its_rename() {
    with_fs(|fs| {
        fs.mkdir(b"/work", 0).unwrap();
        let dir = fs.mkdir(b"/work/build", 0).unwrap();
        let file = fs.create_in(dir, b"out.o", 0).unwrap();
        assert_eq!(fs.open(b"/work/build/out.o").unwrap().id, file);
        // Someone renames the directory, and puts another in its old place.
        fs.rename(b"/work/build", b"/work/old").unwrap();
        let other = fs.mkdir(b"/work/build", 0).unwrap();
        fs.create(b"/work/build/out.o", 0).unwrap();
        // The id still names the first directory and its file.
        assert_eq!(fs.open_in(dir, b"out.o").unwrap().id, file);
        assert_eq!(fs.open_in(dir, b"").unwrap().kind, Kind::Dir);
        assert_ne!(fs.open_in(other, b"out.o").unwrap().id, file);
        let sub = fs.mkdir_in(dir, b"deep", 0).unwrap();
        assert_eq!(fs.open(b"/work/old/deep").unwrap().id, sub);
        fs.commit().unwrap();
    });
}

#[test]
fn a_walk_from_a_directory_never_leaves_it() {
    with_fs(|fs| {
        let dir = fs.mkdir(b"/jail", 0).unwrap();
        fs.create(b"/secret", 0).unwrap();
        fs.mkdir_in(dir, b"a", 0).unwrap();
        for path in [&b".."[..], b"../secret", b"a/../../secret", b"./x", b"a/./b"] {
            assert_eq!(fs.open_in(dir, path), Err(Error::Name), "{:?}", core::str::from_utf8(path));
            assert_eq!(fs.create_in(dir, path, 0), Err(Error::Name));
            assert_eq!(fs.unlink_in(dir, path), Err(Error::Name));
        }
        // A leading slash is only a separator: still inside.
        assert_eq!(fs.open_in(dir, b"/secret"), Err(Error::NotFound));
        assert_eq!(fs.rename_in(ROOT, b"secret", dir, b"../stolen"), Err(Error::Name));
        // A file is not a place to walk from.
        let file = fs.create_in(dir, b"f", 0).unwrap();
        assert_eq!(fs.open_in(file, b"x"), Err(Error::NotDir));
        assert_eq!(fs.create_in(file, b"x", 0), Err(Error::NotDir));
    });
}

#[test]
fn entries_move_between_held_directories() {
    with_fs(|fs| {
        let a = fs.mkdir(b"/a", 0).unwrap();
        let b = fs.mkdir(b"/b", 0).unwrap();
        let file = fs.create_in(a, b"x", 0).unwrap();
        fs.rename_in(a, b"x", b, b"y").unwrap();
        assert_eq!(fs.open(b"/b/y").unwrap().id, file);
        assert_eq!(fs.open_in(a, b"x"), Err(Error::NotFound));
        assert_eq!(fs.entry_in(b, b"sub/name"), Err(Error::NotFound));
        assert_eq!(fs.entry_in(b, b"name"), Ok((b, &b"name"[..])));
        fs.unlink_in(b, b"y").unwrap();
        assert_eq!(fs.open_in(b, b"y"), Err(Error::NotFound));
        // A directory may not move inside itself, however it is named.
        let inner = fs.mkdir_in(a, b"inner", 0).unwrap();
        assert_eq!(fs.rename_in(ROOT, b"a", inner, b"loop"), Err(Error::Name));
    });
}

#[test]
fn a_removed_directory_is_gone_for_its_holder() {
    with_fs(|fs| {
        let dir = fs.mkdir(b"/gone", 0).unwrap();
        fs.remove_path(b"/gone").unwrap();
        // Another object takes the name; ids are never reused, so the old one stays dead.
        let again = fs.mkdir(b"/gone", 0).unwrap();
        assert_ne!(again, dir);
        assert_eq!(fs.open_in(dir, b""), Err(Error::NotFound));
        assert_eq!(fs.create_in(dir, b"x", 0), Err(Error::NotFound));
        assert_eq!(fs.mkdir_in(dir, b"x", 0), Err(Error::NotFound));
        assert_eq!(fs.open(b"/gone/x"), Err(Error::NotFound));
    });
}
