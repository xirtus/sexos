//! Files' folder-layout move-once (servers/sexfiles/src/layout_core.rs) on a RAM disk.
#[path = "../../../servers/sexfiles/src/layout_core.rs"]
mod layout_core;

use layout_core::{alias, migrate, Moved, PATH_MAX};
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

const FOLDERS: [&[u8]; 4] = [b"Documents", b"Music", b"Projects", b"Dresser"];

fn file(fs: &mut Fs<'_, Disk>, path: &[u8], body: &[u8]) -> u64 {
    let id = fs.create(path, 0).unwrap();
    fs.write(id, 0, body, 0).unwrap();
    id
}
fn body(fs: &mut Fs<'_, Disk>, path: &[u8]) -> Vec<u8> {
    let st = fs.open(path).unwrap();
    let mut b = vec![0; st.size as usize];
    fs.read(st.id, 0, &mut b).unwrap();
    b
}

#[test]
fn moves_person_folders_into_home_and_never_replaces() {
    let disk = Disk(Rc::new(RefCell::new(vec![[0; BLOCK]; 2048])));
    let (mut cache, mut slots, mut used, mut pending, mut scratch) = ([[0; BLOCK]; 16], [Slot::EMPTY; 16], [0; 16], [0; 16], [0; BLOCK]);
    let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
    let mut fs = Fs::format(disk.clone(), memory).unwrap();
    for d in [&b"/Inbox"[..], b"/Documents", b"/Pictures", b"/recordings", b"/data", b"/Home", b"/Home/andreas", b"/Home/andreas/Pictures"] { fs.mkdir(d, 0).unwrap(); }
    let doc = file(&mut fs, b"/Documents/letter.txt", b"dear");
    file(&mut fs, b"/Inbox/a.pdf", b"pdf");
    file(&mut fs, b"/recordings/take.mp4", b"video");
    file(&mut fs, b"/Pictures/cat.png", b"old cat");
    file(&mut fs, b"/Pictures/dog.png", b"dog");
    file(&mut fs, b"/Home/andreas/Pictures/cat.png", b"new cat");
    file(&mut fs, b"/data/moan.toml", b"keep");
    fs.commit().unwrap();

    let mut log = Vec::new();
    migrate(&mut fs, b"/Home/andreas", &FOLDERS, 0, &mut |m| log.push(match m {
        Moved::Folder(a, b) => format!("{}>{}", String::from_utf8_lossy(a), String::from_utf8_lossy(b)),
        Moved::Merged(a, m, s) => format!("{} {}+{}", String::from_utf8_lossy(a), m, s),
    })).unwrap();
    fs.commit().unwrap();
    drop(fs);

    let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
    let mut fs = Fs::mount(disk, memory).unwrap();
    // Whole folders moved, same objects.
    assert_eq!(fs.open(b"/Home/andreas/Documents/letter.txt").unwrap().id, doc);
    assert_eq!(body(&mut fs, b"/Home/andreas/Inbox/a.pdf"), b"pdf");
    assert_eq!(body(&mut fs, b"/Home/andreas/Videos/Recordings/take.mp4"), b"video");
    for gone in [&b"/Documents"[..], b"/Inbox", b"/recordings"] { assert_eq!(fs.open(gone), Err(Error::NotFound)); }
    // Merged: the free name moved; the taken one is kept in Older copies, nothing replaced.
    assert_eq!(body(&mut fs, b"/Home/andreas/Pictures/dog.png"), b"dog");
    assert_eq!(body(&mut fs, b"/Home/andreas/Pictures/cat.png"), b"new cat");
    assert_eq!(body(&mut fs, b"/Home/andreas/Pictures/Older copies/cat.png"), b"old cat");
    assert_eq!(fs.open(b"/Pictures"), Err(Error::NotFound));
    assert!(log.contains(&"/Pictures 1+1".to_string()), "{log:?}");
    // Standard folders made; other roots untouched.
    for f in [&b"/Home/andreas/Music"[..], b"/Home/andreas/Projects", b"/Home/andreas/Dresser"] { assert!(fs.open(f).is_ok()); }
    assert_eq!(body(&mut fs, b"/data/moan.toml"), b"keep");
}

#[test]
fn old_names_alias_into_the_home() {
    let mut out = [0u8; PATH_MAX];
    let mut a = |p: &[u8]| alias(b"/Home/andreas", p, &mut out).map(|n| String::from_utf8(out[..n].to_vec()).unwrap());
    assert_eq!(a(b"/Documents/a.pdf").as_deref(), Some("/Home/andreas/Documents/a.pdf"));
    assert_eq!(a(b"/Inbox").as_deref(), Some("/Home/andreas/Inbox"));
    assert_eq!(a(b"/recordings/x.mp4").as_deref(), Some("/Home/andreas/Videos/Recordings/x.mp4"));
    assert_eq!(a(b"/DocumentsX"), None);
    assert_eq!(a(b"/data/moan"), None);
    assert_eq!(a(b"/Home/andreas/Documents"), None);
}
