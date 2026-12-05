// SPDX-License-Identifier: GPL-3.0-only
//! The ports Sexport knows: fan-made native PC versions of console games, rebuilt
//! by static recompilation or from a decompilation, each released by its own team on
//! GitHub. None of them ships the game itself: every one asks for your own copy of
//! the original game's files the first time it starts. Sexport never downloads game
//! data, only the port's program, from the developer's own releases.
//!
//! Also the games already on this machine (SexOS programs), so the library is
//! never empty and Play works today.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// The console's machine code translated into C/C++ and built for PCs.
    Recompiled,
    /// Rebuilt from a decompilation of the original game.
    Decompiled,
    /// A program made for SexOS.
    Native,
}

impl Method {
    pub fn words(self) -> &'static str {
        match self { Method::Recompiled => "Static recompilation", Method::Decompiled => "Decompilation port", Method::Native => "SexOS game" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    /// Short stable name: the game's folder and its line in the library.
    pub id: &'static str,
    pub title: &'static str,
    /// GitHub `owner/name`, or "" for a game on this machine.
    pub repo: &'static str,
    /// For a game on this machine: the program's name in /bin.
    pub program: &'static str,
    pub system: &'static str,
    pub year: u16,
    pub method: Method,
    /// What you need to own to play.
    pub needs: &'static str,
    pub about: &'static str,
    /// Cover colours: top, bottom, and the highlight.
    pub colours: (u32, u32, u32),
}

impl Port {
    pub fn is_native(&self) -> bool { self.method == Method::Native }
    pub fn page(&self) -> alloc::string::String { alloc::format!("https://github.com/{}", self.repo) }
}

const fn port(id: &'static str, title: &'static str, repo: &'static str, system: &'static str, year: u16, method: Method, needs: &'static str, about: &'static str, colours: (u32, u32, u32)) -> Port {
    Port { id, title, repo, program: "", system, year, method, needs, about, colours }
}

pub const PORTS: &[Port] = &[
    port("zelda64recomp", "Zelda 64: Recompiled", "Zelda64Recomp/Zelda64Recomp", "Nintendo 64", 2000, Method::Recompiled,
        "Your own Majora's Mask (US) cartridge dump (.z64)",
        "Majora's Mask, recompiled into a native PC program with N64Recomp: high frame rates, widescreen, modern controls and mods. It builds its code from your cartridge dump the first time it starts.",
        (0x2B1145, 0x0E0716, 0xF2B035)),
    port("unleashedrecomp", "Unleashed Recompiled", "hedge-dev/UnleashedRecomp", "Xbox 360", 2008, Method::Recompiled,
        "Your own Sonic Unleashed (Xbox 360) game files and its title update",
        "Sonic Unleashed, recompiled from the Xbox 360 version with XenonRecomp: high frame rates, ultrawide, and fixes from the community.",
        (0x0F3D8C, 0x061433, 0xF6C343)),
    port("marathonrecomp", "Marathon Recompiled", "sonicnext-dev/MarathonRecomp", "Xbox 360", 2006, Method::Recompiled,
        "Your own Sonic the Hedgehog (2006, Xbox 360) game files",
        "Sonic the Hedgehog (2006), recompiled from the Xbox 360 version with XenonRecomp.",
        (0x0A4D6E, 0x04161F, 0x53D8FB)),
    port("cvlodrecomp", "Castlevania: Legacy of Darkness Recompiled", "fliperama86/cvlod_recomp", "Nintendo 64", 1999, Method::Recompiled,
        "Your own Castlevania: Legacy of Darkness cartridge dump",
        "Castlevania: Legacy of Darkness, recompiled into a native PC program with N64Recomp.",
        (0x3A0D12, 0x120306, 0xC9A26B)),
    port("apeescaperecomp", "Ape Escape Recompiled", "mstan/ApeEscapeRecomp", "PlayStation", 1999, Method::Recompiled,
        "Your own Ape Escape (PlayStation) disc image",
        "Ape Escape, recompiled from the PlayStation version into a native PC program.",
        (0xE0702A, 0x5A1E08, 0xFFE27A)),
    port("shipwright", "Ship of Harkinian", "HarbourMasters/Shipwright", "Nintendo 64", 1998, Method::Decompiled,
        "Your own Ocarina of Time cartridge dump",
        "Ocarina of Time on PC, built from the decompilation by HarbourMasters: high resolutions, 60 FPS and more, with an enhancement menu.",
        (0x1E5631, 0x081A0F, 0xE7C14A)),
    port("2ship2harkinian", "2 Ship 2 Harkinian", "HarbourMasters/2ship2harkinian", "Nintendo 64", 2000, Method::Decompiled,
        "Your own Majora's Mask cartridge dump",
        "Majora's Mask on PC, built from the decompilation by HarbourMasters, with an enhancement menu.",
        (0x4B1B6B, 0x170824, 0xF08A3C)),
    port("spaghettikart", "SpaghettiKart", "HarbourMasters/SpaghettiKart", "Nintendo 64", 1996, Method::Decompiled,
        "Your own Mario Kart 64 cartridge dump",
        "Mario Kart 64 on PC, built from the decompilation by HarbourMasters: widescreen, high frame rates and custom tracks.",
        (0xC8283A, 0x3D0810, 0xFFD54A)),
    port("starship", "Starship", "HarbourMasters/Starship", "Nintendo 64", 1997, Method::Decompiled,
        "Your own Star Fox 64 cartridge dump",
        "Star Fox 64 on PC, built from the decompilation by HarbourMasters.",
        (0x14325E, 0x050B1C, 0x7FD3FF)),
    port("perfectdark", "Perfect Dark", "fgsfdsfgs/perfect_dark", "Nintendo 64", 2000, Method::Decompiled,
        "Your own Perfect Dark cartridge dump",
        "Perfect Dark on PC, built from the decompilation, with mouse look and high frame rates.",
        (0x24262B, 0x09090B, 0xE3412B)),
    port("sm64coopdx", "sm64coopdx", "coop-deluxe/sm64coopdx", "Nintendo 64", 1996, Method::Decompiled,
        "Your own Super Mario 64 cartridge dump",
        "Super Mario 64 on PC with online play for many players, built from the decompilation.",
        (0x2058C8, 0x0A1A40, 0xFFC93C)),
];

/// Games already on this machine.
pub const NATIVE: &[Port] = &[
    Port { id: "driftspark", title: "Driftspark", repo: "", program: "driftspark", system: "SexOS", year: 2026, method: Method::Native,
        needs: "Nothing: it comes with SexOS", about: "An arcade game in C on SDL2, running natively on SexOS: dodge, drift and collect sparks.",
        colours: (0x3B0F4F, 0x0B0412, 0x4BE3C1) },
    Port { id: "velvet", title: "Velvet", repo: "", program: "velvet", system: "SexOS", year: 2026, method: Method::Native,
        needs: "Nothing: it comes with SexOS", about: "Three small original games on SexOS's own toolkit: Snags, Mingle and Twin Flames.",
        colours: (0x5E1028, 0x1A050C, 0xF4C095) },
];

/// A port by id, from either list.
pub fn find(id: &str) -> Option<&'static Port> { PORTS.iter().chain(NATIVE).find(|p| p.id == id) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_are_unique_and_folder_safe() {
        let all: alloc::vec::Vec<_> = PORTS.iter().chain(NATIVE).collect();
        for (i, p) in all.iter().enumerate() {
            assert!(p.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()), "{}", p.id);
            assert!(all[i + 1..].iter().all(|q| q.id != p.id), "{} twice", p.id);
            assert_eq!(p.is_native(), p.repo.is_empty());
            if !p.is_native() { assert!(crate::release::repo_of(p.repo).as_deref() == Some(p.repo)); }
        }
        assert_eq!(find("velvet").unwrap().program, "velvet");
    }
}
