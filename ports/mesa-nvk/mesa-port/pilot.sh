#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -euo pipefail
if [[ $# -ne 3 ]]; then
    echo "Usage: $0 MESA_25_0_3_TAR_XZ SEXOS_LLVM_SDK NEW_OUTPUT_DIR" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
archive=$(realpath "$1")
sdk=$(cd "$2" && pwd)
[[ -f "$sdk/include-c/stdio.h" && -f "$sdk/libcxx/include/c++/v1/vector" ]]
mkdir "$3"
out=$(cd "$3" && pwd)
python3 - "$archive" <<'PY'
import hashlib, sys
with open(sys.argv[1], 'rb') as f:
    digest = hashlib.file_digest(f, 'sha256').hexdigest()
if digest != '5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b':
    raise SystemExit('unexpected Mesa release digest: ' + digest)
PY
tar -xf "$archive" -C "$out"
src="$out/mesa-25.0.3"
patch -d "$src" -p1 < "$here/sexos-no-libdl.patch"
patch -d "$src" -p1 < "$here/sexos-time.patch"
patch -d "$src" -p1 < "$here/sexos-memory-info.patch"
patch -d "$src" -p1 < "$here/sexos-process-name.patch"
patch -d "$src" -p1 < "$here/nak-compiler-bindings.patch"
patch -d "$src" -p1 < "$here/sexos-fourcc.patch"
patch -d "$src" -p1 < "$here/sexos-instance.patch"
cp "$here"/nvkmd_sexos.{c,h} "$here"/sexos-{enumerate.c,enumerate.h,probe-main.c,build-id.ld} "$src/src/nouveau/vulkan/"
mkdir "$src/src/nouveau/vulkan/sexos-pdx"
cp "$here"/../*.h "$src/src/nouveau/vulkan/sexos-pdx/"
make -C "$repo/ports/mesa-nvk" TARGET_CC="clang -fPIC" OUT="$out/discovery" "$out/discovery/libsexos_nvk_discovery.a"

# Mesa verifies source_hash in each wrap. An optional pre-fetched cache
# lets nodownload builds resolve the NAK host proc-macro dependencies.
if [[ -n ${MESA_WRAP_CACHE:-} ]]; then
    mkdir "$src/subprojects/packagecache"
    for name in paste proc-macro2 quote syn unicode-ident; do
        archive_name=$(sed -n 's/^source_filename = //p' "$src/subprojects/$name.wrap")
        cp "$MESA_WRAP_CACHE/$archive_name" "$src/subprojects/packagecache/"
    done
fi

# Build an actual Mesa compiler dependency with the same customized std target
# used for SexOS programs. The standalone manifest leaves the release tree intact.
mkdir "$out/bitview" "$out/crt"
python3 - "$out/bitview/Cargo.toml" "$src" "$repo" <<'PY'
import json, pathlib, sys
pathlib.Path(sys.argv[1]).write_text('[package]\nname="bitview"\nversion="0.0.0"\nedition="2021"\n'
    '[lib]\npath=' + json.dumps(sys.argv[2] + '/src/nouveau/compiler/bitview/lib.rs') + '\n'
    '[dependencies]\nsex-std={path=' + json.dumps(sys.argv[3] + '/crates/sex-std') + '}\n'
    '[[bin]]\nname="bitview-smoke"\npath="main.rs"\n')
PY
cat > "$out/bitview/main.rs" <<'RS'
use bitview::BitViewable;
use sex_std as _;
fn main() {
    let word = std::hint::black_box(0x1740u32);
    assert_eq!(word.get_bit_range_u64(4..16), 0x174);
}
RS
python3 - "$out" "$here" "$repo" <<'PYCRT'
import json, pathlib, sys
out, here, repo = map(pathlib.Path, sys.argv[1:])
def path(p):
    return json.dumps(str(p))
(out/'crt/Cargo.toml').write_text(
    '[package]\nname="sexos_mesa_crt"\nversion="0.0.0"\nedition="2021"\n'
    '[lib]\ncrate-type=["staticlib"]\npath=' + path(here/'crt.rs') +
    '\n[dependencies]\nsex-std={path=' + path(repo/'crates/sex-std') + '}\n'
    'sex-libc={path=' + path(repo/'crates/sex-libc') + '}\n')
(out/'Cargo.toml').write_text('[workspace]\nresolver="2"\nmembers=["bitview", "crt"]\n')
PYCRT
# Use the integration branch's locked versions when resolving the runtime.
cp "$repo/Cargo.lock" "$out/Cargo.lock"
# PILOT_ONLINE=1 (CI): let Cargo and Meson fetch their pinned, hash-checked inputs.
cargo_net=--offline; wrap_mode=nodownload
if [[ -n ${PILOT_ONLINE:-} ]]; then cargo_net=; wrap_mode=default; fi
std_source=$(python3 "$repo/scripts/sex_std_source.py" "$out/std-src")
(cd "$repo" && __CARGO_TESTS_ONLY_SRC_ROOT="$std_source" cargo build $cargo_net -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec \
    --release --target "$repo/x86_64-sex-std.json" \
    --workspace --manifest-path "$out/Cargo.toml" --target-dir "$out/rust-build") \
    2>&1 | tee "$out/bitview.log"

# Exercise vararg forwarding and error publication on the build machine.
cc -std=c11 -D_GNU_SOURCE -Dasprintf=pilot_asprintf -Dvasprintf=pilot_vasprintf \
    -c "$here/asprintf.c" -o "$out/test-asprintf.o"
cc -std=c11 "$here/test-asprintf.c" "$out/test-asprintf.o" -o "$out/test-asprintf"
"$out/test-asprintf"

# The SDK already declares asprintf under BSD feature visibility. Supply
# just its variadic C entry, forwarding allocation and formatting to sex-libc.
clang --target=x86_64-unknown-none-elf --sysroot="$sdk" -isystem "$sdk/include-c" \
    -mno-red-zone -fPIC -O2 -c "$here/asprintf.c" -o "$out/asprintf.o"
llvm-ar rcs "$out/rust-build/x86_64-sex-std/release/libsexos_mesa_crt.a" "$out/asprintf.o"

# Link ordinary C main against real _start, libc and __udivti3. This path
# must succeed before allowing Meson to interpret any feature-link tests.
python3 "$here/cc.py" "$(command -v clang)" \
    "$out/rust-build/x86_64-sex-std/release/libsexos_mesa_crt.a" "$sdk" \
    -isystem "$sdk/include-c" -mno-red-zone -fPIC -O0 "$here/crt-smoke.c" -o "$out/crt-smoke"

# Check the linked NAK helper is a SexOS-format static PIE.
python3 - "$out/rust-build/x86_64-sex-std/release/bitview-smoke" "$out/crt-smoke" <<'PYELF'
import pathlib, struct, sys
for arg in sys.argv[1:]:
    path = pathlib.Path(arg)
    data = path.read_bytes()
    if data[:6] != b'\x7fELF\x02\x01':
        raise SystemExit('expected little-endian ELF64')
    kind, machine = struct.unpack_from('<HH', data, 16)
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    entsize, count = struct.unpack_from('<HH', data, 54)
    types = [struct.unpack_from('<I', data, phoff + i * entsize)[0] for i in range(count)]
    if (kind, machine) != (3, 62) or not entry or 3 in types:
        raise SystemExit('expected x86-64 PIE, nonzero entry, and no PT_INTERP')
    print(f'{path.name}: x86-64 standalone PIE, entry {entry:#x}')
PYELF

# Use the compiled target std as an explicit -L for Meson's direct rustc
# invocations. Keep pkg-config restricted to target .pc files in the SDK.
rust_target_compiler=$(cd "$repo" && rustup which rustc)
python3 - "$out" "$sdk" "$repo" "$rust_target_compiler" <<'PY'
import pathlib, shutil, sys
out,sdk,repo,rustc = map(pathlib.Path, sys.argv[1:])
def program(name):
    p = shutil.which(name)
    if not p:
        raise SystemExit('missing host tool ' + name)
    return p
def q(s):
    s = str(s)
    if "'" in s or '\n' in s or '\\' in s:
        raise SystemExit('unsupported cross-file path: ' + s)
    return "'" + s + "'"
def args(values):
    return '[' + ', '.join(q(s) for s in values) + ']'
cc = program('clang')
triple = '--target=x86_64-unknown-none-elf'
common = [triple, '--sysroot=' + str(sdk), '-isystem', sdk/'include-c', '-mno-red-zone', '-fPIC', '-D_POSIX_C_SOURCE=200809L', '-D_BSD_SOURCE=1', '-D__sexos__=1']
cxx = ['-nostdinc++', '-D_GNU_SOURCE=1', '-isystem', sdk/'libcxx/include/c++/v1']
target_deps = out/'rust-build/x86_64-sex-std/release/deps'
host_deps = out/'rust-build/release/deps'
runtime, = target_deps.glob('libsex_std-*.rlib')
rust_args = [rustc, '-Zunstable-options', '--target', repo/'x86_64-sex-std.json',
             '--extern', 'force:sex_std=' + str(runtime),
             '-C', 'link-arg=-fuse-ld=lld', '-C', 'link-arg=-nostdlib', '-C', 'link-arg=-Wl,-pie',
             '-L', 'dependency=' + str(host_deps), '-L', 'dependency=' + str(target_deps),
             '-L', target_deps]
profile = [program('python3'), repo/'ports/mesa-nvk/mesa-port/cc.py']
archive = out/'rust-build/x86_64-sex-std/release/libsexos_mesa_crt.a'
cross = f"""[binaries]
c = {args(profile + [cc, archive, sdk])}
cpp = {args(profile + [program('clang++'), archive, sdk])}
c_ld = 'lld'
cpp_ld = 'lld'
ar = {q(program('llvm-ar'))}
pkg-config = {q(program('pkg-config'))}
rust_ld = {args([cc, triple])}
rust = {args(rust_args)}

[host_machine]
system = 'sexos'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'

[properties]
needs_exe_wrapper = true
sys_root = {q(sdk)}
sexos_discovery_archive = {q(out/'discovery/libsexos_nvk_discovery.a')}
pkg_config_libdir = {args([sdk/'lib/pkgconfig', sdk/'share/pkgconfig'])}

[built-in options]
c_args = {args(common)}
cpp_args = {args(cxx + common)}
c_link_args = {args(['--sysroot=' + str(sdk)])}
cpp_link_args = {args(['--sysroot=' + str(sdk), '-L' + str(sdk/'libcxx/lib')])}
"""
(out/'sexos.ini').write_text(cross)
# rustup resolves a bare rustc against Ninja's working directory. Host proc
# macros must carry the exact same compiler metadata as target crates.
(out/'native.ini').write_text('[binaries]\nrust = ' + q(rustc) + '\n')
PY
unset PKG_CONFIG_PATH CFLAGS CXXFLAGS CPPFLAGS LDFLAGS CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH LIBRARY_PATH SDKROOT
# Meson forwards rustc's JSON target path to libclang as a target triple.
# Supply Clang's real C ABI and SDK after those generated arguments.
BINDGEN_EXTRA_CLANG_ARGS=$(python3 - "$sdk" <<'PYFLAGS'
import shlex, sys
print(shlex.join(['--target=x86_64-unknown-none-elf', '--sysroot=' + sys.argv[1],
                  '-isystem', sys.argv[1] + '/include-c', '-D_POSIX_C_SOURCE=200809L', '-D_BSD_SOURCE=1', '-D__sexos__=1']))
PYFLAGS
)
export BINDGEN_EXTRA_CLANG_ARGS
meson setup "$out/mesa-build" "$src" --cross-file "$out/sexos.ini" --native-file "$out/native.ini" \
    --wrap-mode="$wrap_mode" -Dplatforms=[] -Dgallium-drivers=[] \
    -Dvulkan-drivers=nouveau -Dglx=disabled -Degl=disabled -Dgbm=disabled \
    -Dopengl=false -Dgles1=disabled -Dgles2=disabled -Dllvm=disabled \
    -Dshader-cache=disabled -Dzlib=disabled -Dzstd=disabled -Dexpat=disabled \
    -Dxmlconfig=disabled -Dbuild-tests=false 2>&1 | tee "$out/configure.log"
# Link the exact object built by Mesa so implicit host time symbols cannot pass.
time_object=src/util/libmesa_util.a.p/os_time.c.o
ninja -C "$out/mesa-build" "$time_object"
python3 "$here/cc.py" "$(command -v clang)" \
    "$out/rust-build/x86_64-sex-std/release/libsexos_mesa_crt.a" "$sdk" \
    -isystem "$sdk/include-c" -mno-red-zone -fPIC "$here/time-smoke.c" \
    "$out/mesa-build/$time_object" -o "$out/time-smoke"
misc_object=src/util/libmesa_util.a.p/os_misc.c.o
ninja -C "$out/mesa-build" "$misc_object"
python3 "$here/cc.py" "$(command -v clang)" \
    "$out/rust-build/x86_64-sex-std/release/libsexos_mesa_crt.a" "$sdk" \
    -isystem "$sdk/include-c" -mno-red-zone -fPIC "$here/memory-info-smoke.c" \
    "$out/mesa-build/$misc_object" -o "$out/memory-info-smoke"
ninja -C "$out/mesa-build" -j4 src/nouveau/compiler/libnak_rs.a 2>&1 | tee "$out/nak.log"
meson compile -C "$out/mesa-build" -j 4 nvk_sexos_probe 2>&1 | tee "$out/build.log"

# Exercise the constructor with Mesa's real NVKMD structures on the build host.
host_endian=; [[ $(uname) == Darwin ]] || host_endian="-DHAVE_ENDIAN_H -D_GNU_SOURCE"
cc -std=gnu11 $host_endian -DHAVE_STRUCT_TIMESPEC -DHAVE_PTHREAD -I"$here/.." \
    -I"$src/src" -I"$src/include" -I"$src/src/nouveau/vulkan" \
    -I"$src/src/nouveau/headers" -I"$src/src/vulkan/runtime" -I"$src/src/vulkan/util" \
    -I"$out/mesa-build/src/vulkan/runtime" -I"$out/mesa-build/src/vulkan/util" \
    "$here/test-nvkmd.c" "$here/nvkmd_sexos.c" -o "$out/test-nvkmd"
"$out/test-nvkmd"
