// SPDX-License-Identifier: GPL-3.0-only
// sexfs at scale against a model: hundreds of files from empty to several MiB in nested
// folders, through every operation Files makes, with `Fs::verify` after every single one.
// The small model test in tests/sexfs.rs checks the tree only at remounts and never grows
// a file past 70 KiB, which is how the 2026-11-29 separator bug (large files cut short,
// then written again) got past it. Built by scripts/sexfs_host_gate.sh with the `repair`
// feature, so every remount also runs the offline checker.
//
// More work: SEXFS_SCALE_SEEDS=N (seeds, default 6), SEXFS_SCALE_OPS=N (operations per
// seed, default 2500), SEXFS_SCALE_SEED=N (that seed alone).
#[path = "../crates/sexfs/src/lib.rs"]
mod sexfs;
use sexfs::*;
use std::collections::{BTreeMap, HashMap};

const MIB: usize = 1 << 20;

/// A sparse device. With `crash_at`, writes past that many fail and a power cut keeps
/// what was flushed plus any part of what was not.
#[derive(Default)]
struct Disk { blocks: HashMap<u64, Box<[u8; BLOCK]>>, volatile: Vec<(u64, Box<[u8; BLOCK]>)>, size: u64, runs: usize, writes: u64, crash_at: Option<u64>, seed: u64 }
impl Disk {
    fn new(size: u64, runs: usize) -> Self { Disk { size, runs, ..Default::default() } }
    fn dead(&self) -> bool { self.crash_at.is_some_and(|at| self.writes >= at) }
    /// The power goes: of the writes since the last flush, each lands, is lost or tears.
    fn cut(&mut self) {
        let mut s = self.seed | 1;
        for (b, d) in std::mem::take(&mut self.volatile) {
            s ^= s << 13; s ^= s >> 7; s ^= s << 17;
            match s % 4 {
                0 | 1 => {}
                2 => { self.blocks.insert(b, d); }
                _ => {
                    let mut torn = self.blocks.get(&b).map(|o| **o).unwrap_or([0; BLOCK]);
                    let cut = (s >> 20) as usize % 8 * 512;
                    torn[..cut].copy_from_slice(&d[..cut]);
                    self.blocks.insert(b, Box::new(torn));
                }
            }
        }
        self.crash_at = None;
    }
}
impl Device for Disk {
    fn blocks(&self) -> u64 { self.size }
    fn run_blocks(&self) -> usize { self.runs.max(1) }
    fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> std::result::Result<(), ()> {
        if block >= self.size { return Err(()); }
        *out = self.volatile.iter().rev().find(|(b, _)| *b == block).map(|(_, d)| **d)
            .or_else(|| self.blocks.get(&block).map(|d| **d)).unwrap_or([0; BLOCK]);
        Ok(())
    }
    fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> std::result::Result<(), ()> {
        if block >= self.size || self.dead() { return Err(()); }
        self.writes += 1;
        if self.crash_at.is_some() { self.volatile.push((block, Box::new(*data))); } else { self.blocks.insert(block, Box::new(*data)); }
        Ok(())
    }
    fn flush(&mut self) -> std::result::Result<(), ()> {
        if self.dead() { return Err(()); }
        for (b, d) in self.volatile.drain(..) { self.blocks.insert(b, d); }
        Ok(())
    }
}

fn memory(blocks: u64, cache: usize) -> Memory<'static> {
    let words = (blocks as usize).div_ceil(64) + 1;
    Memory {
        cache: Box::leak(vec![[0u8; BLOCK]; cache].into_boxed_slice()),
        slots: Box::leak((0..cache).map(|_| Slot::EMPTY).collect::<Vec<_>>().into_boxed_slice()),
        used: Box::leak(vec![0u64; words].into_boxed_slice()),
        pending: Box::leak(vec![0u64; words].into_boxed_slice()),
        scratch: Box::leak(Box::new([0u8; BLOCK])),
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> Option<&'a T> { if v.is_empty() { None } else { Some(&v[self.below(v.len() as u64) as usize]) } }
    /// Mostly small, sometimes large, now and then several MiB: what /bin and /home hold.
    fn size(&mut self) -> usize {
        match self.below(20) {
            0..=10 => self.below(16 * 1024) as usize,
            11..=17 => self.below(512 * 1024) as usize,
            _ => self.below(6 * MIB as u64) as usize,
        }
    }
}
fn bytes(seed: u64, n: usize) -> Vec<u8> {
    let mut s = seed | 1;
    (0..n).map(|_| { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s as u8 }).collect()
}

#[derive(Clone, PartialEq)]
enum Node { File(Vec<u8>), Dir }
type Model = BTreeMap<String, Node>;
fn total(m: &Model) -> usize { m.values().map(|n| if let Node::File(c) = n { c.len() } else { 0 }).sum() }
fn parent(p: &str) -> &str { p.rfind('/').map_or("", |i| &p[..i]) }

fn same_file(fs: &mut Fs<'static, Disk>, path: &str, want: &[u8], at: &str) {
    let st = fs.open(path.as_bytes()).unwrap_or_else(|e| panic!("{at}: open {path}: {e:?}"));
    assert_eq!(st.kind, Kind::File, "{at}: {path} kind");
    assert_eq!(st.size, want.len() as u64, "{at}: {path} size");
    let mut got = vec![0u8; want.len()];
    assert_eq!(fs.read(st.id, 0, &mut got), Ok(want.len()), "{at}: read {path}");
    if got != want {
        let first = got.iter().zip(want).position(|(a, b)| a != b).unwrap();
        panic!("{at}: {path} differs from byte {first} of {}", want.len());
    }
}
fn check_all(fs: &mut Fs<'static, Disk>, model: &Model, at: &str) {
    fs.verify().unwrap_or_else(|e| panic!("{at}: tree invariants: {e:?}"));
    for (path, node) in model {
        match node {
            Node::Dir => assert_eq!(fs.open(path.as_bytes()).map(|s| s.kind), Ok(Kind::Dir), "{at}: {path}"),
            Node::File(c) => same_file(fs, path, c, at),
        }
    }
    // Listings hold exactly the model's names.
    let dirs = std::iter::once(String::new()).chain(model.iter().filter(|(_, n)| **n == Node::Dir).map(|(p, _)| p.clone()));
    for dir in dirs.collect::<Vec<_>>() {
        let id = if dir.is_empty() { ROOT } else { fs.open(dir.as_bytes()).unwrap().id };
        let (mut cursor, mut name, mut seen) = (0, [0u8; NAME_MAX], vec![]);
        while let Some((len, _, _, next)) = fs.read_dir(id, cursor, &mut name).unwrap() {
            let leaf = String::from_utf8(name[..len].to_vec()).unwrap();
            seen.push(if dir.is_empty() { leaf } else { format!("{dir}/{leaf}") });
            cursor = next;
        }
        seen.sort();
        let want: Vec<String> = model.keys().filter(|p| parent(p) == dir).cloned().collect();
        assert_eq!(seen, want, "{at}: listing of {dir:?}");
    }
}

/// Files' WRITE: pieces of at most 64 KiB here (the real ceiling is ~250 KiB). Files also
/// commits once 8 MiB wait; no write here is that big, so commits stay where the model
/// knows of them.
fn write_pieces(fs: &mut Fs<'static, Disk>, id: u64, at: u64, data: &[u8], piece: usize) -> Result<()> {
    let mut done = 0usize;
    while done < data.len() {
        let n = (data.len() - done).min(piece);
        let wrote = fs.write(id, at + done as u64, &data[done..done + n], 1)?;
        assert_eq!(wrote, n, "short write with space to spare");
        done += n;
    }
    Ok(())
}
fn saving(path: &str) -> String {
    match path.rfind('/') { Some(i) => format!("{}/.{}.saving", &path[..i], &path[i + 1..]), None => format!(".{path}.saving") }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Op { Create, Mkdir, Pwrite, Append, ReplaceInPlace, ReplaceAtomic, SaveVersion, Truncate, Remove, Rename, Rmdir, Commit, Rollback, Remount }

/// One random operation on both. Returns the path whose contents it changed.
fn step(fs: &mut Fs<'static, Disk>, model: &mut Model, committed: &mut Model, r: &mut Rng, budget: usize) -> (Op, Option<String>) {
    let dirs: Vec<String> = std::iter::once(String::new()).chain(model.iter().filter(|(_, n)| **n == Node::Dir).map(|(p, _)| p.clone())).collect();
    let files: Vec<String> = model.iter().filter(|(_, n)| matches!(n, Node::File(_))).map(|(p, _)| p.clone()).collect();
    let dir = r.pick(&dirs).unwrap().clone();
    let leaf = format!("f{}", r.below(400));
    let path = if dir.is_empty() { leaf } else { format!("{dir}/{leaf}") };
    let full = total(model) > budget;
    let roll = r.below(100);
    let op = match roll {
        _ if full && roll < 50 => Op::Remove,
        _ if full && roll < 80 => Op::Truncate,
        0..=11 => Op::Create,
        12..=14 => Op::Mkdir,
        15..=29 => Op::Pwrite,
        30..=37 => Op::Append,
        38..=47 => Op::ReplaceInPlace,
        48..=53 => Op::ReplaceAtomic,
        54..=59 => Op::SaveVersion,
        60..=66 => Op::Truncate,
        67..=75 => Op::Remove,
        76..=82 => Op::Rename,
        83..=85 => Op::Rmdir,
        86..=96 => Op::Commit,
        97 => Op::Rollback,
        _ => Op::Remount,
    };
    let file = r.pick(&files).cloned();
    let now = 1;
    match op {
        Op::Create => if !model.contains_key(&path) && dirs.len() + files.len() < 1500 {
            let id = fs.create(path.as_bytes(), now).unwrap();
            let data = bytes(r.next(), if r.below(2) == 0 { 0 } else { r.size() });
            write_pieces(fs, id, 0, &data, 64 * 1024).unwrap();
            model.insert(path.clone(), Node::File(data));
            return (op, Some(path));
        },
        Op::Mkdir => if !model.contains_key(&path) && dir.matches('/').count() < 4 && dirs.len() < 60 {
            fs.mkdir(path.as_bytes(), now).unwrap();
            model.insert(path, Node::Dir);
        },
        Op::Pwrite => if let Some(p) = file {
            let id = fs.open(p.as_bytes()).unwrap().id;
            let Some(Node::File(c)) = model.get_mut(&p) else { unreachable!() };
            let at = r.below(c.len() as u64 + 64 * 1024) as usize;
            let data = bytes(r.next(), r.size().min(MIB));
            write_pieces(fs, id, at as u64, &data, 1 + r.below(64 * 1024) as usize).unwrap();
            if c.len() < at + data.len() { c.resize(at + data.len(), 0); }
            c[at..at + data.len()].copy_from_slice(&data);
            return (op, Some(p));
        },
        Op::Append => if let Some(p) = file {
            let id = fs.open(p.as_bytes()).unwrap().id;
            let Some(Node::File(c)) = model.get_mut(&p) else { unreachable!() };
            let data = bytes(r.next(), r.size());
            write_pieces(fs, id, c.len() as u64, &data, 64 * 1024).unwrap();
            c.extend_from_slice(&data);
            return (op, Some(p));
        },
        // What sex_app files::write did until 2026-11-29, and what POSIX O_TRUNC does.
        Op::ReplaceInPlace => if let Some(p) = file {
            let id = fs.open(p.as_bytes()).unwrap().id;
            fs.truncate(id, 0, now).unwrap();
            fs.commit().unwrap();
            if let Some(Node::File(c)) = model.get_mut(&p) { c.clear(); }
            *committed = model.clone();
            let data = bytes(r.next(), r.size());
            write_pieces(fs, id, 0, &data, 64 * 1024).unwrap();
            model.insert(p.clone(), Node::File(data));
            return (op, Some(p));
        },
        // What it does now: the saving name, then a rename over the file.
        Op::ReplaceAtomic => {
            let target = if r.below(4) == 0 || file.is_none() { path.clone() } else { file.unwrap() };
            if matches!(model.get(&target), Some(Node::Dir)) { return (op, None); }
            let temp = saving(&target);
            if !model.contains_key(&temp) {
                let id = fs.create(temp.as_bytes(), now).unwrap();
                let data = bytes(r.next(), r.size());
                write_pieces(fs, id, 0, &data, 64 * 1024).unwrap();
                fs.rename(temp.as_bytes(), target.as_bytes()).unwrap();
                fs.commit().unwrap();
                model.insert(target.clone(), Node::File(data));
                *committed = model.clone();
                return (op, Some(target));
            }
        }
        // A save that keeps the version it replaces (format 2): the old file moves to a
        // version name, the new one (the old bytes with a few changes) takes its place,
        // and they share every block that did not change. Both stay ordinary files that
        // every other operation then writes, cuts and removes.
        Op::SaveVersion => if let Some(p) = file {
            let Some(Node::File(old)) = model.get(&p).cloned() else { unreachable!() };
            let (temp, kept) = (saving(&p), format!("{p}.v{}", r.below(1000)));
            if model.contains_key(&temp) || model.contains_key(&kept) { return (op, None); }
            let mut data = old.clone();
            for _ in 0..r.below(4) {
                if data.is_empty() { break; }
                let at = r.below(data.len() as u64) as usize;
                let n = (1 + r.below(9000) as usize).min(data.len() - at);
                data[at..at + n].copy_from_slice(&bytes(r.next(), n));
            }
            if r.below(3) == 0 { data.extend_from_slice(&bytes(r.next(), r.below(20_000) as usize)); }
            let id = fs.create(temp.as_bytes(), now).unwrap();
            write_pieces(fs, id, 0, &data, 64 * 1024).unwrap();
            let old_id = fs.open(p.as_bytes()).unwrap().id;
            fs.rename(p.as_bytes(), kept.as_bytes()).unwrap();
            fs.rename(temp.as_bytes(), p.as_bytes()).unwrap();
            let mut buf = vec![0u8; 2 * BLOCK];
            let shared = fs.share_unchanged(id, old_id, &mut buf).unwrap();
            let same = old.chunks(BLOCK).zip(data.chunks(BLOCK)).filter(|(a, b)| a == b).count() as u64;
            // Fewer where the old file had holes (nothing on disk to share).
            assert!(shared <= same, "shared {shared} blocks, only {same} unchanged");
            model.insert(kept, Node::File(old));
            model.insert(p.clone(), Node::File(data));
            return (op, Some(p));
        },
        Op::Truncate => if let Some(p) = file {
            let id = fs.open(p.as_bytes()).unwrap().id;
            let Some(Node::File(c)) = model.get_mut(&p) else { unreachable!() };
            let size = match r.below(3) { 0 => 0, 1 => r.below(c.len() as u64 + 1) as usize, _ => r.size() };
            fs.truncate(id, size as u64, now).unwrap();
            c.resize(size, 0);
            return (op, Some(p));
        },
        Op::Remove => if let Some(p) = file {
            fs.remove_path(p.as_bytes()).unwrap();
            model.remove(&p);
            assert_eq!(fs.open(p.as_bytes()).map(|_| ()), Err(Error::NotFound), "{p} still there after remove");
        },
        Op::Rename => if let Some(p) = file {
            if !matches!(model.get(&path), Some(Node::Dir)) {
                fs.rename(p.as_bytes(), path.as_bytes()).unwrap();
                if p != path { let n = model.remove(&p).unwrap(); model.insert(path.clone(), n); }
                return (op, Some(path));
            }
        },
        Op::Rmdir => {
            let empty: Vec<String> = dirs.iter().filter(|d| !d.is_empty() && !model.keys().any(|k| parent(k) == d.as_str())).cloned().collect();
            if let Some(d) = r.pick(&empty) { fs.remove_path(d.as_bytes()).unwrap(); model.remove(d); }
        }
        Op::Commit => { fs.commit().unwrap(); *committed = model.clone(); }
        Op::Rollback => { fs.rollback().unwrap(); *model = committed.clone(); }
        Op::Remount => {} // the caller has the device
    }
    (op, None)
}

fn fresh(blocks: u64, cache: usize, runs: usize) -> Fs<'static, Disk> { fresh_version(blocks, cache, runs, 2) }
fn fresh_version(blocks: u64, cache: usize, runs: usize, version: u32) -> Fs<'static, Disk> {
    Fs::format_version(Disk::new(blocks, runs), memory(blocks, cache), version).unwrap()
}
fn remount(mut fs: Fs<'static, Disk>) -> Fs<'static, Disk> {
    // Free space in memory is exactly what the tree names (the map the commit saved).
    let mut counts = vec![0u8; fs.statfs().total as usize];
    let audit = fs.audit(&mut counts).expect("audit");
    assert!(audit.clean(), "audit before remount: {audit:?}");
    let (mut dev, mem) = fs.into_parts();
    let report = check::check(&mut dev, false).expect("offline check reads the volume");
    assert!(report.clean(), "offline check: {report:?}");
    let fs = Fs::mount(dev, mem).expect("mount");
    assert_eq!(fs.misplaced(), 0, "mount found misplaced records");
    fs
}
fn env(name: &str, default: u64) -> u64 { std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default) }

fn run_seed(seed: u64, ops: u64) -> BTreeMap<Op, u64> {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let blocks = 256 * 1024; // 1 GiB
    // Tiny, middling and Files-sized caches: eviction mid-split is where trees break.
    let cache = [48, 256, 1024][seed as usize % 3];
    let runs = [1, 64][seed as usize % 2];
    let budget = [48, 160][seed as usize % 2] * MIB;
    // Every third seed (the first among them) on format 1: a volume an older system wrote,
    // which keeps one record per block. Its far bigger tree is also where the separator
    // rules get the gate's negative control caught.
    let version = if seed % 3 == 1 { 1 } else { 2 };
    let mut fs = fresh_version(blocks, cache, runs, version);
    let empty_free = fs.statfs().free;
    let empty_nodes = fs.verify().unwrap().0;
    let (mut model, mut committed) = (Model::new(), Model::new());
    let mut seen = BTreeMap::new();
    let mut peak = (0usize, 0u64, 0u64, 0usize);
    for tick in 0..ops {
        let (op, touched) = step(&mut fs, &mut model, &mut committed, &mut r, budget);
        *seen.entry(op).or_insert(0) += 1;
        let at = format!("seed {seed} op {tick} {op:?}");
        // The tree's invariants after every operation, and the file it touched.
        let (nodes, data) = fs.verify().unwrap_or_else(|e| panic!("{at}: tree invariants: {e:?}"));
        peak.0 = peak.0.max(model.len()); peak.1 = peak.1.max(nodes); peak.2 = peak.2.max(data); peak.3 = peak.3.max(total(&model));
        if let Some(p) = touched { if let Some(Node::File(c)) = model.get(&p) { same_file(&mut fs, &p, c, &at); } }
        let st = fs.statfs();
        assert!(st.free <= st.total, "{at}: free {} of {}", st.free, st.total);
        if op == Op::Remount {
            fs.commit().unwrap();
            committed = model.clone();
            fs = remount(fs);
            check_all(&mut fs, &model, &at);
        } else if tick % 100 == 99 {
            check_all(&mut fs, &model, &at);
        }
    }
    // Everything goes, and every block comes back.
    fs.commit().unwrap();
    fs = remount(fs);
    check_all(&mut fs, &model, &format!("seed {seed} end"));
    let mut paths: Vec<String> = model.keys().cloned().collect();
    paths.sort_by_key(|p| std::cmp::Reverse(p.matches('/').count()));
    for p in paths { fs.remove_path(p.as_bytes()).unwrap(); fs.verify().unwrap(); }
    fs.commit().unwrap();
    fs = remount(fs);
    check_all(&mut fs, &Model::new(), &format!("seed {seed} emptied"));
    // Every data block comes back; the tree may keep a node or two more than it began with
    // (underfull nodes are not merged), and its free-space map records with them.
    let nodes = fs.verify().unwrap().0;
    assert_eq!(fs.statfs().free + nodes, empty_free + empty_nodes, "seed {seed}: blocks lost once everything was removed");
    let mut counts = vec![0u8; blocks as usize];
    let audit = fs.audit(&mut counts).unwrap();
    assert!(audit.clean(), "seed {seed}: {audit:?}");
    assert_eq!(fs.version(), version);
    eprintln!("[sexfs.scale] seed={seed} format={version} cache={cache} runs={runs} peak_names={} peak_nodes={} peak_block_records={} peak_mib={}", peak.0, peak.1, peak.2, peak.3 / MIB);
    seen
}

#[test]
fn hundreds_of_files_to_several_mib_match_a_model_with_verify_after_every_operation() {
    let ops = env("SEXFS_SCALE_OPS", 2500);
    let seeds: Vec<u64> = match std::env::var("SEXFS_SCALE_SEED").ok().and_then(|v| v.parse().ok()) {
        Some(s) => vec![s],
        None => (1..=env("SEXFS_SCALE_SEEDS", 6)).collect(),
    };
    let mut all = BTreeMap::new();
    for seed in seeds {
        let started = std::time::Instant::now();
        for (op, n) in run_seed(seed, ops) { *all.entry(op).or_insert(0u64) += n; }
        eprintln!("[sexfs.scale] seed={seed} ops={ops} ms={}", started.elapsed().as_millis());
    }
    // Every kind of operation ran.
    for op in [Op::Create, Op::Mkdir, Op::Pwrite, Op::Append, Op::ReplaceInPlace, Op::ReplaceAtomic, Op::Truncate, Op::Remove, Op::Rename, Op::Rmdir, Op::Commit, Op::Rollback, Op::Remount] {
        assert!(all.get(&op).copied().unwrap_or(0) > 0, "{op:?} never ran");
    }
    eprintln!("[sexfs.scale] PASS ops={all:?}");
}

/// The promise sex_app files::write now makes: replacing a file through its saving
/// name, a power cut at any write leaves the old file or the new one, whole, never a
/// mix or an empty file. (Cut short and written in place, the same cut leaves it empty
/// or half written: the second half of this test shows that, so it keeps meaning it.)
#[test]
fn a_power_cut_while_replacing_a_file_leaves_the_old_or_the_new_whole() {
    let (blocks, cache) = (64 * 1024u64, 256usize);
    let (mut atomic_old, mut atomic_new, mut in_place_broken) = (0, 0, 0);
    for seed in 1..=120u64 {
        for atomic in [true, false] {
            let mut r = Rng(seed.wrapping_mul(0xD134_2543_DE82_EF95) | 1);
            let mut fs = fresh(blocks, cache, [1, 64][seed as usize % 2]);
            fs.mkdir(b"/home", 1).unwrap();
            // Neighbours, so the tree is more than one leaf.
            for i in 0..30 {
                let p = format!("/home/n{i}");
                let id = fs.create(p.as_bytes(), 1).unwrap();
                write_pieces(&mut fs, id, 0, &bytes(1000 + i, r.size().min(MIB)), 64 * 1024).unwrap();
            }
            let old = bytes(r.next(), 200 * 1024 + r.below(3 * MIB as u64) as usize);
            let new = bytes(r.next(), 100 * 1024 + r.below(3 * MIB as u64) as usize);
            let id = fs.create(b"/home/doc", 1).unwrap();
            write_pieces(&mut fs, id, 0, &old, 64 * 1024).unwrap();
            fs.commit().unwrap();
            // Cut somewhere inside the replace's own writes.
            let span = (new.len() / BLOCK) as u64 + 40;
            fs.device().crash_at = Some(fs.device().writes + 1 + r.below(span));
            fs.device().seed = r.next();
            let _ = (|| -> Result<()> {
                if atomic {
                    let t = fs.create(b"/home/.doc.saving", 1)?;
                    write_pieces(&mut fs, t, 0, &new, 64 * 1024)?;
                    fs.rename(b"/home/.doc.saving", b"/home/doc")?;
                    fs.commit()
                } else {
                    fs.truncate(id, 0, 1)?;
                    fs.commit()?;
                    write_pieces(&mut fs, id, 0, &new, 64 * 1024)?;
                    fs.commit()
                }
            })();
            let (mut dev, mem) = fs.into_parts();
            dev.cut();
            let mut fs = Fs::mount(dev, mem).expect("every cut mounts");
            fs.verify().unwrap();
            let st = fs.open(b"/home/doc").expect("the file is still there");
            let mut got = vec![0u8; st.size as usize];
            fs.read(st.id, 0, &mut got).unwrap();
            let (is_old, is_new) = (got == old, got == new);
            if atomic {
                assert!(is_old || is_new, "seed {seed}: replace through the saving name left {} bytes, neither old nor new", got.len());
                if is_old { atomic_old += 1 } else { atomic_new += 1 }
            } else if !is_old && !is_new {
                in_place_broken += 1;
            }
        }
    }
    eprintln!("[sexfs.replace] atomic_old={atomic_old} atomic_new={atomic_new} in_place_broken={in_place_broken}");
    assert!(atomic_old > 0 && atomic_new > 0, "cuts must land both before and after the rename's commit");
    assert!(in_place_broken > 0, "the in-place control never lost the file: the cut misses the window");
}

/// A save that keeps the replaced file as a version (`rename_keeping`, autosave and
/// revision history): a power cut anywhere in it leaves either the old file at its name
/// and no version, or the new file at its name and the old one whole as the version.
#[test]
fn a_power_cut_while_saving_a_version_leaves_old_or_new_and_never_loses_the_version() {
    let (blocks, cache) = (64 * 1024u64, 256usize);
    let (mut before, mut after) = (0, 0);
    for seed in 1..=120u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut fs = fresh(blocks, cache, [1, 64][seed as usize % 2]);
        fs.mkdir(b"/home", 1).unwrap();
        fs.mkdir(b"/home/.versions", 1).unwrap();
        fs.mkdir(b"/home/.versions/doc", 1).unwrap();
        for i in 0..30 {
            let p = format!("/home/n{i}");
            let id = fs.create(p.as_bytes(), 1).unwrap();
            write_pieces(&mut fs, id, 0, &bytes(2000 + i, r.size().min(MIB)), 64 * 1024).unwrap();
        }
        let old = bytes(r.next(), 50 * 1024 + r.below(2 * MIB as u64) as usize);
        let new = bytes(r.next(), 50 * 1024 + r.below(2 * MIB as u64) as usize);
        let id = fs.create(b"/home/doc", 1).unwrap();
        write_pieces(&mut fs, id, 0, &old, 64 * 1024).unwrap();
        fs.commit().unwrap();
        let span = (new.len() / BLOCK) as u64 + 40;
        fs.device().crash_at = Some(fs.device().writes + 1 + r.below(span));
        fs.device().seed = r.next();
        let _ = (|| -> Result<()> {
            let t = fs.create(b"/home/.doc.saving", 1)?;
            write_pieces(&mut fs, t, 0, &new, 64 * 1024)?;
            fs.rename_keeping(b"/home/.doc.saving", b"/home/doc", b"/home/.versions/doc/v1")?;
            fs.commit()
        })();
        let (mut dev, mem) = fs.into_parts();
        dev.cut();
        let mut fs = Fs::mount(dev, mem).expect("every cut mounts");
        fs.verify().unwrap();
        let read = |fs: &mut Fs<'_, _>, path: &[u8]| -> Option<Vec<u8>> {
            let st = fs.open(path).ok()?;
            let mut got = vec![0u8; st.size as usize];
            fs.read(st.id, 0, &mut got).unwrap();
            Some(got)
        };
        let doc = read(&mut fs, b"/home/doc").expect("the file is still there");
        let version = read(&mut fs, b"/home/.versions/doc/v1");
        if doc == old {
            assert!(version.is_none(), "seed {seed}: old file in place but a version appeared");
            before += 1;
        } else {
            assert!(doc == new, "seed {seed}: {} bytes at the name, neither old nor new", doc.len());
            assert!(version.as_deref() == Some(&old[..]), "seed {seed}: new file in place but the version is not the old file");
            after += 1;
        }
    }
    eprintln!("[sexfs.keep] before={before} after={after}");
    assert!(before > 0 && after > 0, "cuts must land both before and after the keeping save's commit");
}
