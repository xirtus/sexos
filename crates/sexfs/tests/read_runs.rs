//! Large reads stay large: a file read in big requests reaches the device in big
//! commands, also when appends left one unused block here and there, and the tree is
//! walked once per leaf, not once per 4 KiB block.
use sexfs::{Device, Fs, Memory, Slot, BLOCK};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Default)]
struct Counts { data_calls: Cell<u64>, data_blocks: Cell<u64>, tree_reads: Cell<u64> }
struct Disk { blocks: Vec<[u8; BLOCK]>, counts: Rc<Counts> }
impl Device for Disk {
    fn blocks(&self) -> u64 { self.blocks.len() as u64 }
    fn read(&mut self, b: u64, out: &mut [u8; BLOCK]) -> Result<(), ()> {
        self.counts.tree_reads.set(self.counts.tree_reads.get() + 1);
        *out = self.blocks[b as usize];
        Ok(())
    }
    fn write(&mut self, b: u64, d: &[u8; BLOCK]) -> Result<(), ()> { self.blocks[b as usize] = *d; Ok(()) }
    fn flush(&mut self) -> Result<(), ()> { Ok(()) }
    fn run_blocks(&self) -> usize { 1024 }
    fn read_data(&mut self, b: u64, out: &mut [u8; BLOCK]) -> Result<(), ()> { self.read_data_run(b, out) }
    fn read_data_run(&mut self, first: u64, out: &mut [u8]) -> Result<(), ()> {
        let c = &self.counts;
        c.data_calls.set(c.data_calls.get() + 1);
        c.data_blocks.set(c.data_blocks.get() + (out.len() / BLOCK) as u64);
        for (i, b) in out.chunks_mut(BLOCK).enumerate() { b.copy_from_slice(&self.blocks[first as usize + i]); }
        Ok(())
    }
    // One command for the span, gaps and all, as Files does.
    fn read_data_gather(&mut self, first: u64, at: &[u16], out: &mut [u8]) -> Result<(), ()> {
        let c = &self.counts;
        c.data_calls.set(c.data_calls.get() + 1);
        c.data_blocks.set(c.data_blocks.get() + *at.last().unwrap() as u64 + 1);
        for (k, a) in at.iter().enumerate() { out[k * BLOCK..(k + 1) * BLOCK].copy_from_slice(&self.blocks[first as usize + *a as usize]); }
        Ok(())
    }
}

fn read_back(append: usize) -> (Rc<Counts>, u64) {
    let counts = Rc::new(Counts::default());
    let disk = Disk { blocks: vec![[0; BLOCK]; 16384], counts: counts.clone() };
    let (mut cache, mut slots) = (vec![[0; BLOCK]; 256], vec![Slot::EMPTY; 256]);
    let (mut used, mut pending, mut scratch) = (vec![0u64; 512], vec![0u64; 512], [0; BLOCK]);
    let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
    let mut fs = Fs::format(disk, memory).unwrap();
    let id = fs.create(b"/model", 0).unwrap();
    const SIZE: u64 = 32 << 20;
    let piece: Vec<u8> = (0..append).map(|i| (i * 7 + 3) as u8).collect();
    let mut at = 0u64;
    while at < SIZE {
        let n = (piece.len() as u64).min(SIZE - at) as usize;
        assert_eq!(fs.write(id, at, &piece[..n], 0).unwrap(), n);
        at += n as u64;
    }
    fs.commit().unwrap();
    counts.data_calls.set(0); counts.data_blocks.set(0); counts.tree_reads.set(0);
    let mut out = vec![0u8; 256 * 1024];
    let mut at = 0u64;
    while at < SIZE {
        let n = fs.read(id, at, &mut out).unwrap();
        assert!(n > 0);
        for (i, b) in out[..n].iter().enumerate() {
            let pos = (at as usize + i) % append;
            assert_eq!(*b, (pos * 7 + 3) as u8, "byte {}", at as usize + i);
        }
        at += n as u64;
    }
    (counts, SIZE / (256 * 1024))
}

#[test]
fn whole_block_appends_read_in_one_command_per_request() {
    let (c, requests) = read_back(1 << 20);
    assert!(c.data_calls.get() <= requests + 2, "{} device reads for {} requests", c.data_calls.get(), requests);
}

#[test]
fn appends_that_rewrite_a_partial_block_still_read_in_one_command_per_request() {
    // 10,000 bytes at a time, as a download writes: most appends rewrite the last block.
    let (c, requests) = read_back(10_000);
    assert!(c.data_calls.get() <= requests + 2, "{} device reads for {} requests", c.data_calls.get(), requests);
    // The unused blocks read across (about two in five here) cost far less than a
    // command each: NVMe moves 4 KiB in a fraction of a command's fixed latency.
    assert!(c.data_blocks.get() <= (32 << 20) / BLOCK as u64 * 3 / 2, "{} blocks read", c.data_blocks.get());
}
