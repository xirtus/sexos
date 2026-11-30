// SPDX-License-Identifier: GPL-3.0-only
//! Complete snapshots in the app's confined folder, shared by simultaneous BrootLite runs.
use alloc::{format, vec, vec::Vec};
use sex_app::{files, Window};

pub fn read(window: &mut Window, name: &str, limit: usize) -> Option<Vec<u8>> {
    let size = files::size(window, name.as_bytes()).ok()?;
    if size == 0 || size > limit as u64 {
        return None;
    }
    let mut bytes = vec![0; size as usize];
    let read = files::read(window, name.as_bytes(), &mut bytes).ok()?;
    (read == bytes.len()).then_some(bytes)
}

pub fn replace(window: &mut Window, name: &str, bytes: &[u8]) {
    let staging = format!("catalog-{}.tmp", window.task);
    if files::write(window, staging.as_bytes(), bytes)
        .and_then(|()| files::rename(window, staging.as_bytes(), name.as_bytes()))
        .is_err()
    {
        let _ = files::remove(window, staging.as_bytes());
    }
}
