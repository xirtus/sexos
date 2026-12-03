pub const KERNEL: u8 = 0;
pub const UNTRUSTED: u8 = 15;

use core::sync::atomic::{AtomicU8, Ordering};

/// Runtime gate used by naked interrupt/syscall assembly paths.
/// 1 => rdpkru/wrpkru instructions are valid on this CPU.
#[unsafe(no_mangle)]
pub static PKU_ENABLED: AtomicU8 = AtomicU8::new(0);

/// Checks if the CPU supports Memory Protection Keys (PKU).
pub fn is_pku_supported() -> bool {
    raw_cpuid::CpuId::new().get_extended_feature_info().is_some_and(|f| f.has_pku())
}

/// Enables Memory Protection Keys (PKU) in the CR4 register.
pub unsafe fn enable_pku() {
    use x86_64::registers::control::{Cr4, Cr4Flags};
    Cr4::update(|f| f.insert(Cr4Flags::PROTECTION_KEY_USER));
    crate::serial_println!("PKU: Protection Keys enabled in CR4.");
}

#[inline(always)]
pub fn set_pku_enabled(enabled: bool) { PKU_ENABLED.store(enabled as u8, Ordering::Release); }

#[inline(always)]
pub unsafe fn rdpkru() -> u32 {
    if PKU_ENABLED.load(Ordering::Acquire) == 0 { return 0; }
    let pkru: u32;
    core::arch::asm!("xor ecx, ecx", "rdpkru", out("eax") pkru, out("edx") _, out("ecx") _, options(nomem, nostack, preserves_flags));
    pkru
}

#[inline(always)]
pub unsafe fn wrpkru(mask: u32) {
    if PKU_ENABLED.load(Ordering::Acquire) == 0 { return; }
    core::arch::asm!("xor ecx, ecx", "xor edx, edx", "wrpkru", in("eax") mask, out("ecx") _, out("edx") _, options(nomem, nostack));
}

#[inline(always)]
unsafe fn write_pkey_and_invlpg(entry: *mut u64, pkey: u8, extra_bits: u64, va: u64) {
    *entry = ((*entry | extra_bits) & !(0xF << 59)) | ((pkey as u64 & 0xF) << 59);
    core::arch::asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags));
}

pub unsafe fn tag_virtual_address(va: u64, pkey: u8) {
    let hhdm = crate::HHDM_REQUEST.response().unwrap().offset;
    let pml4 = (x86_64::registers::control::Cr3::read().0.start_address().as_u64() + hhdm) as *const u64;
    let (pml4_i, pdpt_i, pd_i, pt_i) = (((va >> 39) & 0x1FF) as usize, ((va >> 30) & 0x1FF) as usize, ((va >> 21) & 0x1FF) as usize, ((va >> 12) & 0x1FF) as usize);

    let pml4e = *pml4.add(pml4_i);
    if (pml4e & 1) == 0 { return; }
    let pdpt = ((pml4e & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    let pdpte = *pdpt.add(pdpt_i);
    if (pdpte & 1) == 0 { return; }
    if (pdpte & (1 << 7)) != 0 { return write_pkey_and_invlpg(pdpt.add(pdpt_i), pkey, 0, va); }

    let pd = ((pdpte & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    let pde = *pd.add(pd_i);
    if (pde & 1) == 0 { return; }
    if (pde & (1 << 7)) != 0 { return write_pkey_and_invlpg(pd.add(pd_i), pkey, 0, va); }

    let pt = ((pde & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    write_pkey_and_invlpg(pt.add(pt_i), pkey, 0, va);
}

/// Replaces the huge-page entry at `slot` (`size` bytes, 1 GiB or 2 MiB) with a table
/// of 512 entries mapping the same frames with the same flags: 2 MiB pages, or 4 KiB
/// ones, whose PAT bit is bit 7 instead of 12. Returns the new entry.
unsafe fn split_huge(slot: *mut u64, size: u64, va: u64) -> u64 {
    let hhdm = crate::HHDM_REQUEST.response().unwrap().offset;
    let entry = *slot;
    let (child, base) = (size >> 9, entry & 0x000F_FFFF_FFFF_F000 & !(size - 1));
    let mut flags = entry & !0x000F_FFFF_FFFF_F000;
    if child == 4096 { flags &= !(1 << 7); if entry & (1 << 12) != 0 { flags |= 1 << 7; } } else { flags |= entry & (1 << 12); }
    let table = crate::memory::allocator::GLOBAL_ALLOCATOR.alloc(0).expect("PKU_SPLIT_TABLE");
    let leaves = (table + hhdm) as *mut u64;
    for i in 0..512 { *leaves.add(i) = base + i as u64 * child | flags; }
    let new = table | 0x3;
    *slot = new;
    core::arch::asm!("invlpg [{0}]", in(reg) va, options(nostack, preserves_flags));
    new
}

/// Set USER_ACCESSIBLE, WRITABLE, and PKEY on the terminal page table entry
/// for the given virtual address. A 2MiB or 1GiB page holding it is split first.
pub unsafe fn set_page_user_accessible(va: u64, pkey: u8) {
    let hhdm = crate::HHDM_REQUEST.response().unwrap().offset;
    let pml4 = (x86_64::registers::control::Cr3::read().0.start_address().as_u64() + hhdm) as *mut u64;
    let (pml4_i, pdpt_i, pd_i, pt_i) = (((va >> 39) & 0x1FF) as usize, ((va >> 30) & 0x1FF) as usize, ((va >> 21) & 0x1FF) as usize, ((va >> 12) & 0x1FF) as usize);

    let mut pml4e = *pml4.add(pml4_i);
    if (pml4e & 1) == 0 { return; }
    pml4e |= 0x6;
    *pml4.add(pml4_i) = pml4e;

    let pdpt = ((pml4e & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    let mut pdpte = *pdpt.add(pdpt_i);
    if (pdpte & 1) == 0 { return; }
    // A huge page is split first, before any bit changes (audit S17).
    if (pdpte & (1 << 7)) != 0 { pdpte = split_huge(pdpt.add(pdpt_i), 1 << 30, va); }
    pdpte |= 0x6;
    *pdpt.add(pdpt_i) = pdpte;

    let pd = ((pdpte & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    let mut pde = *pd.add(pd_i);
    if (pde & 1) == 0 { return; }
    if (pde & (1 << 7)) != 0 { pde = split_huge(pd.add(pd_i), 1 << 21, va); }
    pde |= 0x6;
    *pd.add(pd_i) = pde;

    let pt = ((pde & 0xFFFF_FFFF_FFFF_F000) + hhdm) as *mut u64;
    if (*pt.add(pt_i) & 1) == 0 { return; }
    write_pkey_and_invlpg(pt.add(pt_i), pkey, 0x6 | (1 << 63), va);
}
