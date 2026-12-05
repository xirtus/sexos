//! `rename_keeping`: a save replaces a file and keeps the old one as a version, with no
//! copy. The kept file must read back whole after a remount, free space must account for
//! both, and removing the version must give its blocks back.
use sexfs::{Device, Error, Fs, Memory, Slot, BLOCK};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
struct Disk(Rc<RefCell<Vec<[u8; BLOCK]>>>);
impl Device for Disk {
    fn blocks(&self) -> u64 { self.0.borrow().len() as u64 }
    fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> Result<(), ()> { *out = self.0.borrow()[block as usize]; Ok(()) }
    fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> Result<(), ()> { self.0.borrow_mut()[block as usize] = *data; Ok(()) }
    fn flush(&mut self) -> Result<(), ()> { Ok(()) }
}

struct Mem { cache: Vec<[u8; BLOCK]>, slots: Vec<Slot>, used: Vec<u64>, pending: Vec<u64>, scratch: [u8; BLOCK] }
impl Mem {
    fn new() -> Self { Self { cache: vec![[0; BLOCK]; 32], slots: vec![Slot::EMPTY; 32], used: vec![0; 64], pending: vec![0; 64], scratch: [0; BLOCK] } }
    fn get(&mut self) -> Memory<'_> { Memory { cache: &mut self.cache, slots: &mut self.slots, used: &mut self.used, pending: &mut self.pending, scratch: &mut self.scratch } }
}

fn read_all(fs: &mut Fs<'_, Disk>, path: &[u8]) -> Vec<u8> {
    let st = fs.open(path).unwrap();
    let mut out = vec![0; st.size as usize];
    assert_eq!(fs.read(st.id, 0, &mut out), Ok(out.len()));
    out
}

/// The save `sex_app::files::write` does, keeping what it replaces at `keep`.
fn save(fs: &mut Fs<'_, Disk>, data: &[u8], keep: &[u8]) -> bool {
    let id = fs.create(b"/Docs/.note.txt.saving", 1).unwrap();
    assert_eq!(fs.write(id, 0, data, 1), Ok(data.len()));
    let kept = fs.rename_keeping(b"/Docs/.note.txt.saving", b"/Docs/note.txt", keep).unwrap();
    fs.commit().unwrap();
    kept
}

fn body(n: usize, len: usize) -> Vec<u8> { (0..len).map(|i| (i * 7 + n * 31) as u8).collect() }

#[test]
fn every_save_keeps_the_file_it_replaces_whole_across_a_remount() {
    let disk = Disk(Rc::new(RefCell::new(vec![[0; BLOCK]; 4096])));
    let mut mem = Mem::new();
    let mut fs = Fs::format(disk.clone(), mem.get()).unwrap();
    fs.mkdir(b"/Docs", 0).unwrap();
    fs.mkdir(b"/Docs/.versions", 0).unwrap();
    fs.mkdir(b"/Docs/.versions/note.txt", 0).unwrap();
    fs.commit().unwrap();
    // The first save has nothing to keep.
    assert!(!save(&mut fs, &body(0, 5000), b"/Docs/.versions/note.txt/v0"));
    assert_eq!(fs.open(b"/Docs/.versions/note.txt/v0"), Err(Error::NotFound));
    for n in 1..6 {
        let keep = format!("/Docs/.versions/note.txt/v{n}");
        assert!(save(&mut fs, &body(n, 3000 + n * 1500), keep.as_bytes()));
    }
    fs.verify().unwrap();
    let free_with_versions = fs.statfs().free;
    drop(fs);

    let mut fs = Fs::mount(disk.clone(), mem.get()).unwrap();
    fs.verify().unwrap();
    assert_eq!(fs.statfs().free, free_with_versions);
    assert_eq!(read_all(&mut fs, b"/Docs/note.txt"), body(5, 3000 + 5 * 1500));
    for n in 1..6 {
        // Version n holds what save n replaced: save n-1's bytes.
        let keep = format!("/Docs/.versions/note.txt/v{n}");
        let want = if n == 1 { body(0, 5000) } else { body(n - 1, 3000 + (n - 1) * 1500) };
        assert_eq!(read_all(&mut fs, keep.as_bytes()), want, "version {n}");
    }
    assert_eq!(fs.open(b"/Docs/.note.txt.saving"), Err(Error::NotFound));

    // Pruning a version gives its blocks back; nothing else moves.
    for n in 1..6 { fs.remove_path(format!("/Docs/.versions/note.txt/v{n}").as_bytes()).unwrap(); }
    fs.commit().unwrap();
    let free_after_prune = fs.statfs().free;
    assert!(free_after_prune > free_with_versions);
    drop(fs);
    let mut fs = Fs::mount(disk, mem.get()).unwrap();
    fs.verify().unwrap();
    assert_eq!(fs.statfs().free, free_after_prune);
    assert_eq!(read_all(&mut fs, b"/Docs/note.txt"), body(5, 3000 + 5 * 1500));
}

#[test]
fn a_taken_or_missing_keep_name_refuses_before_anything_changes() {
    let disk = Disk(Rc::new(RefCell::new(vec![[0; BLOCK]; 1024])));
    let mut mem = Mem::new();
    let mut fs = Fs::format(disk, mem.get()).unwrap();
    fs.mkdir(b"/v", 0).unwrap();
    let old = fs.create(b"/a", 0).unwrap();
    fs.write(old, 0, b"old", 0).unwrap();
    let new = fs.create(b"/b", 0).unwrap();
    fs.write(new, 0, b"new", 0).unwrap();
    fs.create(b"/v/taken", 0).unwrap();
    fs.mkdir(b"/dir", 0).unwrap();
    fs.commit().unwrap();

    assert_eq!(fs.rename_keeping(b"/b", b"/a", b"/v/taken"), Err(Error::Exists));
    assert_eq!(fs.rename_keeping(b"/b", b"/a", b"/nowhere/k"), Err(Error::NotFound));
    assert_eq!(fs.rename_keeping(b"/b", b"/dir", b"/v/k"), Err(Error::IsDir));
    assert_eq!(fs.rename_keeping(b"/dir", b"/a", b"/v/k"), Err(Error::IsDir));
    assert!(!fs.has_changes());
    assert_eq!(read_all(&mut fs, b"/a"), b"old");
    assert_eq!(read_all(&mut fs, b"/b"), b"new");
    // Onto itself: nothing to keep, nothing changes.
    assert_eq!(fs.rename_keeping(b"/a", b"/a", b"/v/k"), Ok(false));

    assert_eq!(fs.rename_keeping(b"/b", b"/a", b"/v/k"), Ok(true));
    fs.commit().unwrap();
    assert_eq!(fs.open(b"/v/k").unwrap().id, old);
    assert_eq!(fs.open(b"/a").unwrap().id, new);
    assert_eq!(fs.open(b"/b"), Err(Error::NotFound));
    fs.verify().unwrap();
}
