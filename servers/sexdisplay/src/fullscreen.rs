// SPDX-License-Identifier: GPL-3.0-only
//! Draw one program pixel page edge to edge, independent of desktop chrome.

/// The caller holds a published program page, whose dimensions were checked
/// against its grant on intake. Never sample outside it while a resize is pending.
pub(super) unsafe fn paint(out: &mut [u32], width: usize, page: *const u32, pw: usize, ph: usize) {
    if page.is_null() || pw == 0 || ph == 0 {
        out.fill(0);
        return;
    }
    let height = out.len() / width;
    if (pw, ph) == (width, height) {
        // The shown page is stable while Display reads it (the program paints
        // the other): one block copy, then a vectorised mask.
        unsafe { core::ptr::copy_nonoverlapping(page, out.as_mut_ptr(), out.len()); }
        for pixel in out.iter_mut() { *pixel &= 0x00ff_ffff; }
        return;
    }
    // The previous client size may be on screen for one publication before
    // the program has answered its resize event with the full-size page.
    for (y, row) in out.chunks_exact_mut(width).enumerate() {
        let src = unsafe { page.add((y * ph / height) * pw) };
        for (x, pixel) in row.iter_mut().enumerate() {
            *pixel = unsafe { src.add(x * pw / width).read_volatile() } & 0x00ff_ffff;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_page_covers_all_scanout_edges() {
        let page = [0xff00_0001, 2, 3, 4];
        let mut out = [55; 8];
        unsafe { paint(&mut out, 4, page.as_ptr(), 2, 2); }
        assert_eq!(out, [1, 1, 2, 2, 3, 3, 4, 4]);
        unsafe { paint(&mut out[..4], 2, page.as_ptr(), 2, 2); }
        assert_eq!(&out[..4], &[1, 2, 3, 4]);
        unsafe { paint(&mut out, 4, core::ptr::null(), 0, 0); }
        assert_eq!(out, [0; 8]);
    }
}
