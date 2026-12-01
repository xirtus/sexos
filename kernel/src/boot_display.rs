//! Seeded before task admission; exact BOOT roles query through sex-pdx.
use super::boot_display_state::Info;
static INFO: spin::Once<Info> = spin::Once::new();
pub fn init(info: Info) {
    assert!(INFO.get().is_none(), "BOOT_DISPLAY_ALREADY_SEEDED");
    assert!(info.width > 0 && info.height > 0 && info.pitch >= info.width * 4);
    INFO.call_once(|| info);
}
pub fn query(caller: u32, kind: u64, a: u64, b: u64) -> Option<u64> {
    INFO.get()?.query(caller, kind, [a, b])
}

#[cfg(target_arch = "x86_64")]
static INVENTORY: spin::Once<Option<super::boot_fb_inventory::Inventory>> = spin::Once::new();

#[cfg(target_arch = "x86_64")]
pub(crate) fn capture_framebuffers(hhdm: u64, map: &limine::request::MemmapResponse) {
    INVENTORY.call_once(|| {
        let response = crate::FB_REQUEST.response()?;
        super::boot_fb_inventory::Inventory::capture(hhdm, response.framebuffers().iter().map(|f| (f.address() as u64, f.pitch, f.height)),
            |base, end| map.entries().iter().any(|e| {
                e.type_ == limine::memmap::MEMMAP_FRAMEBUFFER && e.base <= base
                    && e.base.checked_add(e.length).is_some_and(|limit| end <= limit)
            }))
    });
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn nvidia_console(bar1: u64, inst: u64) -> Option<[u64; 4]> {
    INVENTORY.get()?.as_ref()?.console(bar1, inst)
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn nvidia_framebuffers_disjoint(bars: [u64; 3]) -> Option<bool> {
    INVENTORY.get()?.as_ref()?.disjoint_from_bars(bars)
}
