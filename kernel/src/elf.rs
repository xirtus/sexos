use crate::memory::manager::GlobalVas;
use x86_64::{VirtAddr, structures::paging::PageTableFlags};
use crate::{serial_println, boot_trace};

/// Minimal ELF64 Header structure.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ElfHeader {
    pub magic: [u8; 4],
    pub class: u8,
    pub data: u8,
    pub version: u8,
    pub osabi: u8,
    pub abiversion: u8,
    pub pad: [u8; 7],
    pub elf_type: u16,
    pub machine: u16,
    pub version2: u32,
    pub entry: u64,
    pub phoff: u64,
    pub shoff: u64,
    pub flags: u32,
    pub ehsize: u16,
    pub phentsize: u16,
    pub phnum: u16,
    pub shentsize: u16,
    pub shnum: u16,
    pub shstrndx: u16,
}

/// Minimal ELF64 Program Header structure.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ProgramHeader {
    pub p_type: u32,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
}

pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

/// ELF64 Dynamic Entry structure.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DynamicEntry {
    pub d_tag: u64,
    pub d_val: u64,
}

// Dynamic tags relevant to relocation
const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_RELACOUNT: u64 = 0x6ffffff9;

/// ELF64 RELA relocation entry.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RelaEntry {
    pub r_offset: u64,   // Location to apply relocation (virtual address)
    pub r_info: u64,     // Type and symbol index
    pub r_addend: i64,   // Constant addend
}

const R_X86_64_RELATIVE: u64 = 8;

fn ph_at<'a>(elf_data: &'a [u8], header: &ElfHeader, i: usize) -> &'a ProgramHeader {
    unsafe { &*(elf_data.as_ptr().add(header.phoff as usize + i * header.phentsize as usize) as *const ProgramHeader) }
}

fn load_bias(elf_data: &[u8], header: &ElfHeader) -> Result<u64, &'static str> {
    let mut min_vaddr = u64::MAX;
    for i in 0..header.phnum as usize {
        let ph = ph_at(elf_data, header, i);
        if ph.p_type == PT_LOAD && ph.p_memsz > 0 { min_vaddr = min_vaddr.min(ph.p_vaddr); }
    }
    if min_vaddr == u64::MAX { return Err("ELF: no PT_LOAD segments"); }
    Ok(min_vaddr)
}

pub fn load_elf_for_pd(elf_data: &[u8], vas: &mut GlobalVas, pku_key: u8, load_base: VirtAddr) -> Result<VirtAddr, &'static str> {
    let header = unsafe { &*(elf_data.as_ptr() as *const ElfHeader) };
    if header.magic != [0x7f, b'E', b'L', b'F'] { return Err("ELF: Invalid magic number"); }
    let min_vaddr = load_bias(elf_data, header)?;
    boot_trace!("ELF: Valid header. Entry point: {:#x} min_vaddr={:#x}", header.entry, min_vaddr);
    let ph_count = header.phnum as usize;

    for i in 0..ph_count {
        let ph = ph_at(elf_data, header, i);
        if ph.p_type != PT_LOAD { continue; }
        let segment_vaddr = load_base + ph.p_vaddr.saturating_sub(min_vaddr);
        boot_trace!("ELF: Loading segment: vaddr={:#x}, memsz={:#x} (Key: {})", segment_vaddr.as_u64(), ph.p_memsz, pku_key);

        // Stage-1 mapping: supervisor writable + USER so upper levels are user-capable.
        let map_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
        let mut final_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        if (ph.p_flags & PF_W) != 0 { final_flags |= PageTableFlags::WRITABLE; }
        if (ph.p_flags & PF_X) == 0 { final_flags |= PageTableFlags::NO_EXECUTE; }
        let page_count = (ph.p_memsz + 4095) / 4096;
        boot_trace!("ELF: PT_LOAD idx={} vstart={:#x} vend={:#x} filesz={:#x} memsz={:#x} flags=R{}W{}X{} pages={}",
            i, segment_vaddr.as_u64(), segment_vaddr.as_u64().saturating_add(ph.p_memsz), ph.p_filesz, ph.p_memsz,
            if (ph.p_flags & PF_R) != 0 { "+" } else { "-" },
            if (ph.p_flags & PF_W) != 0 { "+" } else { "-" },
            if (ph.p_flags & PF_X) != 0 { "+" } else { "-" }, page_count);
        boot_trace!("loader.map relocated old_va={:#x} -> new_va={:#x} flags={:?}", ph.p_vaddr, segment_vaddr.as_u64(), final_flags);

        vas.map_pku_range(segment_vaddr, ph.p_memsz, map_flags, pku_key)?;
        let dest = segment_vaddr.as_mut_ptr::<u8>();
        let src = &elf_data[ph.p_offset as usize..ph.p_offset as usize + ph.p_filesz as usize];
        crate::smap::user(|| unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), dest, ph.p_filesz as usize);
            if ph.p_memsz > ph.p_filesz {
                core::ptr::write_bytes(dest.add(ph.p_filesz as usize), 0, (ph.p_memsz - ph.p_filesz) as usize);
            }
        });

        {
            use x86_64::structures::paging::{Mapper, Page, Size4KiB};
            let start_page = Page::<Size4KiB>::containing_address(segment_vaddr);
            let end_page = Page::<Size4KiB>::containing_address(segment_vaddr + ph.p_memsz.saturating_sub(1u64));
            let bits = PageTableFlags::from_bits_retain(crate::app_resource_state::final_elf_flags(final_flags.bits(), pku_key));
            for page in Page::range_inclusive(start_page, end_page) {
                unsafe { vas.mapper.update_flags(page, bits).map_err(|_| "ELF: update_flags failed")?.flush(); }
            }
            boot_trace!("   → Finalized segment flags={:?}", final_flags);
        }

        if segment_vaddr.as_u64() <= 0x4000_0000 && 0x4000_0000 < segment_vaddr.as_u64().saturating_add(ph.p_memsz) {
            match crate::memory::manager::read_pte_flags(VirtAddr::new(0x4000_0000)) {
                Ok(pte) => { boot_trace!("ELF: final PTE @0x40000000 = {:#x}", pte); }
                Err(e) => { serial_println!("ELF: final PTE @0x40000000 unavailable: {}", e); }
            }
        }
    }

    // 3. Apply R_X86_64_RELATIVE relocations from PT_DYNAMIC.
    for i in 0..ph_count {
        let ph = ph_at(elf_data, header, i);
        if ph.p_type != PT_DYNAMIC { continue; }
        let (mut rel_offset, mut rel_size, mut rel_ent, mut rel_count) = (0u64, 0u64, 24u64, 0u64);
        let dyn_file_off = ph.p_offset as usize;
        for j in 0..(ph.p_memsz / 16) {
            let entry = unsafe { &*(elf_data.as_ptr().add(dyn_file_off + (j * 16) as usize) as *const DynamicEntry) };
            match entry.d_tag {
                DT_RELA => rel_offset = entry.d_val,
                DT_RELASZ => rel_size = entry.d_val,
                DT_RELAENT => rel_ent = entry.d_val,
                DT_RELACOUNT => rel_count = entry.d_val,
                DT_NULL => break,
                _ => {}
            }
        }
        if rel_count > 0 && rel_size > 0 && rel_ent > 0 {
            let mut rela_file_off: u64 = 0;
            for k in 0..ph_count {
                let ph2 = ph_at(elf_data, header, k);
                if ph2.p_type == PT_LOAD && rel_offset >= ph2.p_vaddr && rel_offset < ph2.p_vaddr + ph2.p_filesz {
                    rela_file_off = ph2.p_offset + (rel_offset - ph2.p_vaddr);
                    break;
                }
            }
            if rela_file_off > 0 && rela_file_off as usize + (rel_count * rel_ent) as usize <= elf_data.len() {
                let mut applied: u64 = 0;
                for k in 0..rel_count {
                    let rela = unsafe { &*(elf_data.as_ptr().add(rela_file_off as usize + (k * rel_ent) as usize) as *const RelaEntry) };
                    if (rela.r_info & 0xffff_ffff) == R_X86_64_RELATIVE {
                        let target_vaddr = load_base.as_u64() + rela.r_offset.saturating_sub(min_vaddr);
                        let write_val = load_base.as_u64() + rela.r_addend as u64;
                        crate::smap::user(|| unsafe { core::ptr::write_volatile(target_vaddr as *mut u64, write_val) });
                        applied += 1;
                    }
                }
                boot_trace!("ELF: applied {} R_X86_64_RELATIVE relocations", applied);
            } else {
                serial_println!("ELF: R_X86_64_RELATIVE table not in LOAD segment, skipping");
            }
        }
        break;
    }

    // BOOT services keep the programs' rule (sex_pdx::program_code): no W+X segment,
    // and no WRPKRU/XRSTOR/XRSTORS in code, checked on the relocated bytes.
    for i in 0..ph_count {
        let ph = ph_at(elf_data, header, i);
        if ph.p_type != PT_LOAD || ph.p_flags & PF_X == 0 { continue; }
        if ph.p_flags & PF_W != 0 { return Err("ELF: writable and executable segment"); }
        let at = load_base.as_u64() + ph.p_vaddr.saturating_sub(min_vaddr);
        let code = unsafe { core::slice::from_raw_parts(at as *const u8, ph.p_memsz as usize) };
        if let Some(offset) = sex_pdx::program_code::Scan::new().feed(code, false) {
            serial_println!("[boot.service.rejected] reason=key_instruction segment={} offset={:#x}", i, offset);
            return Err("ELF: code holds a protection-key instruction");
        }
    }
    Ok(load_base + header.entry.saturating_sub(min_vaddr))
}
