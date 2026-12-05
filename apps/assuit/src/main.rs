// SPDX-License-Identifier: GPL-3.0-only
//! Assuit: the SexOS word processor. `run assuit NAME.docx` opens a document in the
//! program's folder (docx, doc, odt, rtf, html, md or txt; a name that does not exist
//! yet starts an empty document saved there). With no name it opens `welcome.docx`,
//! writing it first if it is missing.
//!
//! The engine is WordCraft's (github.com/storytold/wordcraft, MIT OR Apache-2.0): its
//! document model, Word-compatible layout, file formats, undo and every command run
//! unchanged, and its renderer draws the pages. Its egui interface follows when egui
//! runs on sex-app; until then [`ui`] shows the caret's page.
//!
//! Keys are WordCraft's (Word's): arrows, Home/End, Ctrl+arrows, Shift to select,
//! Enter, Backspace, Delete, Ctrl+B/I/U, Ctrl+Z/Y, Ctrl+A. Ctrl+S saves (a .doc beside
//! itself as .docx), Ctrl+Shift+S saves as and Ctrl+O opens through Loom, the system
//! file dialog (`sex_app::doc`); Ctrl+Shift+E writes a copy in Assuit's own folder (the
//! extension picks docx, odt, rtf, html, md, txt or pdf), Ctrl+Shift+Y applies a
//! paragraph style, Ctrl+P writes a PDF beside the file, Ctrl+G goes to a page, Ctrl+= and
//! Ctrl+- zoom. A click places the caret; the wheel scrolls. Unsaved changes are kept
//! aside after a quiet moment, and come back the next time the file opens; closing with
//! unsaved changes asks Save, Discard or Cancel.
#![cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod ai_writing_assist;
mod book;
mod comments_track;
mod crdt_doc;
mod outline_export;
#[cfg(target_os = "hermit")]
mod ui;

/// The first document, hand-written WordprocessingML (apps/assuit/make_welcome.py).
const WELCOME: &[u8] = include_bytes!("../assets/welcome.docx");

#[cfg(target_os = "hermit")]
fn main() {
    let name = std::env::args().nth(1).unwrap_or_else(|| {
        if std::fs::metadata("welcome.docx").is_err() {
            if let Err(e) = std::fs::write("welcome.docx", WELCOME) { eprintln!("Could not write welcome.docx: {e}"); }
        }
        "welcome.docx".to_string()
    });
    let recovered = book::Book::open_recovered(&name);
    let was_recovered = recovered.is_some();
    let opened = match recovered {
        Some(book) => Ok(book),
        None if std::fs::metadata(&name).is_ok() => book::Book::open(&name),
        None => Ok(book::Book::blank(&name)),
    };
    let mut book = match opened {
        Ok(book) => book,
        Err(message) => {
            println!("Assuit could not open {name}: {message}\n\nPut a document in this program's folder and run: assuit NAME.docx");
            std::process::exit(1);
        }
    };
    // Language packs grafted in Settings › Languages: one machine-wide folder every app
    // that checks spelling reads (sex-langpacks). English is built in (SCOWL).
    wordcraft_engine::proof::packs::set_packs_dir(Some(std::path::PathBuf::from(sex_langpacks::SPELLED_DIR)));
    let packs = wordcraft_engine::proof::packs::installed();
    sex_std::record(&format!("[assuit.language-packs] grafted={} errors={}", packs.len(), wordcraft_engine::proof::packs::load_errors().len()));
    let (target, task) = sex_std::identity();
    sex_std::record(&format!("[assuit.open] target={target} task={task} name={name} pages={}", book.pages()));
    let window = sex_std::window();
    let ui = ui::Ui::new(book, name);
    let ui = if was_recovered { sex_std::record("[assuit.recovered]"); ui.recovered() } else { ui };
    ui.run(window);
    std::process::exit(0);
}

/// On the host the engine runs only under `cargo test`.
#[cfg(not(target_os = "hermit"))]
fn main() {}
