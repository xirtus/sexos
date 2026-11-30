// SPDX-License-Identifier: GPL-3.0-only
//! Host counterparts of the window, clipboard and serial services used by viewer tests.
#![allow(dead_code)]
#[path = "../../../crates/sex-pdx/src/app_key.rs"]
pub mod app_key;
#[path = "../../../crates/sex-pdx/src/app_pointer.rs"]
pub mod app_pointer;
pub mod sex_pdx {
    pub use super::{app_key, app_pointer};
}

pub fn record(_: &str) {}

pub mod sex_app {
    use super::app_key::Key;

    pub struct Window {
        pub size: (usize, usize),
        pub pixels: Vec<u32>,
        pub clipboard: String,
    }

    impl Window {
        pub fn size(&self) -> (usize, usize) { self.size }
        pub fn pixels(&mut self) -> &mut [u32] { &mut self.pixels }
        pub fn show_pixels(&self, _: usize, _: usize) {}
        pub fn title(&self, _: &[u8]) {}
    }

    pub mod clipboard {
        pub fn copy(window: &mut super::Window, text: &str) -> Result<(), ()> {
            window.clipboard = text.to_owned();
            Ok(())
        }
    }
    pub mod files {
        pub mod direct {
            pub fn sync() {}
        }
    }

    pub enum Nav { Left, Right, Up, Down, Home, End, Delete }
    pub fn nav(_: Key) -> Option<Nav> { panic!("unexpected navigation in viewer test") }
    pub fn typed(key: Key) -> Option<u8> { key.char().filter(char::is_ascii).map(|c| c as u8) }
    pub fn text(key: Key) -> Option<char> { key.char() }
}
