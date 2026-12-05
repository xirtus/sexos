// SPDX-License-Identifier: GPL-3.0-only
//! Pixel pages on demand. BOOT gives every program row its pixel region
//! (`boot_memory::init_pixel_regions`): a writable view for the program and a read-only
//! one for Display, page tables made and no page present. The first touch of a page
//! from either side gives it one zeroed frame both views map, and every frame goes back
//! when the row's run retires. A window nobody opens costs no memory, and a small window
//! only the pages it paints. Nothing is minted: views, keys and rights were fixed at BOOT.
use crate::app_resource_state::PHYSICAL_MASK;
use spin::Mutex;

#[derive(Clone, Copy)]
struct Row { target: u32, display: u32, program: u64, shown: u64, length: u64, key: u8, display_key: u8, held: u64 }
static ROWS: Mutex<[Option<Row>; 64]> = Mutex::new([None; 64]);

/// BOOT only: row `target`'s views, `program` writable and `shown` Display's.
pub fn add(target: u32, display: u32, program: u64, shown: u64, length: u64, key: u8, display_key: u8) {
    let mut rows = ROWS.lock();
    assert!(rows.iter().flatten().all(|r| r.target != target), "BOOT_PIXEL_PAGES_TWICE");
    *rows.iter_mut().find(|r| r.is_none()).expect("BOOT_PIXEL_PAGES_FULL") =
        Some(Row { target, display, program, shown, length, key, display_key, held: 0 });
}

/// A not-present touch of `va` by domain `pd`: Some(true) once the page is there in
/// both views, None when `va` is no pixel page of `pd` or no memory is left.
pub fn commit(pd: u32, va: u64) -> Option<bool> {
    let va = va & !0xFFF;
    let mut rows = ROWS.lock();
    let row = rows.iter_mut().flatten().find(|r| (r.target == pd && va.wrapping_sub(r.program) < r.length)
        || (r.display == pd && va.wrapping_sub(r.shown) < r.length))?;
    let program = row.target == pd && va.wrapping_sub(row.program) < row.length;
    let offset = if program { va - row.program } else { va - row.shown };
    let mine = crate::boot_memory::existing_leaf_address(row.program + offset)? as *mut u64;
    let theirs = crate::boot_memory::existing_leaf_address(row.shown + offset)? as *mut u64;
    // Only this table sets these leaves, under its lock, the program's first.
    let mut entry = unsafe { core::ptr::read_volatile(mine) };
    if entry & 1 == 0 {
        // A program past the memory floor is refused; Display never is, as it would die.
        let frame = if program { crate::program_frames::take() } else { crate::program_frames::take_past_floor() }?;
        // Present, writable, user, no execute, the row's key.
        entry = frame | 7 | ((row.key as u64) << 59) | (1 << 63);
        unsafe { core::ptr::write_volatile(mine, entry); }
        row.held += 1;
    }
    if unsafe { core::ptr::read_volatile(theirs) } & 1 == 0 {
        // Present, user, read-only, no execute, Display's key.
        let shown = (entry & PHYSICAL_MASK) | 5 | ((row.display_key as u64) << 59) | (1 << 63);
        unsafe { core::ptr::write_volatile(theirs, shown); }
    }
    // The leaves were clear, so no core holds a translation for them.
    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
    Some(true)
}

/// Row `target`'s run has ended: its pixel frames go back for anyone to use, after one
/// shootdown. A later touch (Display reading a closed window) gets a fresh zeroed page.
pub fn release(target: u32) {
    let (mut frames, mut pages) = (alloc::vec::Vec::new(), alloc::vec::Vec::new());
    {
        let mut rows = ROWS.lock();
        let Some(row) = rows.iter_mut().flatten().find(|r| r.target == target && r.held != 0) else { return };
        for offset in (0..row.length).step_by(4096) {
            let Some(mine) = crate::boot_memory::existing_leaf_address(row.program + offset) else { continue };
            let entry = unsafe { core::ptr::read_volatile(mine as *const u64) };
            if entry & 1 == 0 { continue; }
            if let Some(theirs) = crate::boot_memory::existing_leaf_address(row.shown + offset) {
                unsafe { core::ptr::write_volatile(theirs as *mut u64, 0); }
            }
            unsafe { core::ptr::write_volatile(mine as *mut u64, 0); }
            frames.push(entry & PHYSICAL_MASK);
            pages.extend([row.program + offset, row.shown + offset]);
        }
        row.held = 0;
    }
    // No core may wait on the table's lock while a shootdown waits on it.
    crate::smp::tlb::flush_pages(pages.len(), pages.iter().copied());
    for &frame in &frames { crate::program_frames::give(frame); }
    crate::serial_println!("[pixel.pages.release] target={} pages={} free_pages={}", target, frames.len(), crate::program_frames::available());
}
