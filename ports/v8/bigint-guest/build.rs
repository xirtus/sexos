// SPDX-License-Identifier: GPL-3.0-only
use std::{env, path::PathBuf};

fn main() {
    let objects = PathBuf::from(env::var_os("V8_OBJECT_DIR").expect("build with build.sh"));
    println!("cargo:rerun-if-env-changed=V8_OBJECT_DIR");
    println!("cargo:rustc-link-arg=-pie");
    for name in ["bitwise.o", "probe.o"] {
        let object = objects.join(name);
        println!("cargo:rerun-if-changed={}", object.display());
        println!("cargo:rustc-link-arg={}", object.display());
    }
}
