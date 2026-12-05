// The time this crate was built, for `SystemTime` until programs have a civil clock
// (see src/sys.rs). SOURCE_DATE_EPOCH wins, for reproducible builds.
fn main() {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    let now = std::env::var("SOURCE_DATE_EPOCH").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    });
    println!("cargo:rustc-env=SEX_STD_BUILT={now}");
    host_symbols();
}

/// What this library gives a shared object it loads (src/dl.rs): every `#[no_mangle]`
/// function here, by name. Written as `HOST`, a table of names and addresses.
fn host_symbols() {
    println!("cargo:rerun-if-changed=src");
    let mut names: Vec<String> = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir("src").unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")).collect();
    files.sort();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.trim() != "#[no_mangle]" { continue; }
            let Some(decl) = lines[i + 1..].iter().take(3).find(|l| l.contains("extern \"C\" fn ")) else { panic!("{}:{}: #[no_mangle] without a function", file.display(), i + 1) };
            let name = decl.split("extern \"C\" fn ").nth(1).unwrap().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap();
            // The program's entry is no call a library makes.
            if name != "_start" && !names.iter().any(|n| n == name) { names.push(name.to_string()); }
        }
    }
    let mut out = String::from("mod host_symbols {\n    extern \"C\" {\n");
    for (i, name) in names.iter().enumerate() { out += &format!("        #[link_name = \"{name}\"] pub fn s{i}();\n"); }
    out += "    }\n}\n/// Names and addresses of what this library exports to shared objects.\nstatic HOST: &[(&[u8], unsafe extern \"C\" fn())] = &[\n";
    for (i, name) in names.iter().enumerate() { out += &format!("    (b\"{name}\", host_symbols::s{i}),\n"); }
    out += "];\n";
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("dl_host.rs"), out).unwrap();
}
