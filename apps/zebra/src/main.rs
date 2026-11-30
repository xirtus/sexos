// SPDX-License-Identifier: GPL-3.0-only
//! Zebra on SexOS: the same runner as on any other system (`zebra info|run|serve|bench`),
//! built on SexOS's standard library. `run +net zebra serve MODEL.gguf` answers the
//! OpenAI-compatible API on 127.0.0.1:8080 for Vegavis and other local programs.
fn main() {
    sex_std::name_window(b"Zebra");
    zebra_cli::main()
}
