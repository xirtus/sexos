// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! sex-l10n: one localization layer for every SexOS program.
//!
//! - [`Strings`] reads Fluent message catalogues (`.ftl`) and formats messages with
//!   plurals, falling back to English and then to the message id.
//! - [`LANGUAGES`] lists the languages SexOS speaks, with each culture's own way of
//!   writing numbers, dates, times and quotes ([`format`]), its script, direction,
//!   input method and the keyboards and time zone setup suggests.
//! - [`catalogs::SYSTEM`] is the shared catalogue: the setup assistant, the Languages
//!   page and what every app is ([`names`]).
//! - Serbo-Croatian Cyrillic is spelled from the Latin catalogue letter for letter
//!   ([`translit`]), so the two never drift apart.
//!
//! Programs read the person's choice from `sex_config` (`locale.language`) and build
//! their [`Strings`] again when the settings generation changes: a language switch
//! applies at once, with no reboot. Design and naming policy: docs/LOCALIZATION.md.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod catalogs;
pub mod fluent;
pub mod format;
pub mod languages;
pub mod more;
pub mod names;
pub mod plural;
pub mod translit;

pub use fluent::{serves, Arg, Catalog, Problem, Strings};
pub use languages::{language, Conventions, DateOrder, Direction, Input, Language, Review, Script, Weekday, LANGUAGES, TAGS};
pub use more::{more, MORE};
pub use plural::plural;
