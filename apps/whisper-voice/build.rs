// eSpeak NG keeps large buffers on the stack while it translates a clause.
fn main() {
    println!("cargo:rustc-link-arg-bins=-zstack-size=8388608");
    // The loader refuses code holding WRPKRU/XRSTOR bytes; a displacement can hold them
    // by chance. scripts/sexos_build_trace.sh then relinks with SEX_LAYOUT_SEED, which
    // moves every section.
    println!("cargo:rerun-if-env-changed=SEX_LAYOUT_SEED");
    if let Some(seed) = std::env::var("SEX_LAYOUT_SEED").ok().filter(|s| !s.is_empty() && s != "0") {
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.rodata*={seed}");
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.text*={seed}");
    }
}
