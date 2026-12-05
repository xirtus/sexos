#!/bin/sh
set -eu
app_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
sdk=$(CDPATH='' cd -- "${1:?Usage: build.sh /path/to/current-sexos-sdk [output-directory]}" && pwd)
export SEXOS_FFMPEG=${SEXOS_FFMPEG:-"$sdk/target/ffmpeg"}
if [ ! -f "$SEXOS_FFMPEG/lib/libavcodec.a" ]; then
    printf '%s\n' 'Set SEXOS_FFMPEG to SexOS FFmpeg archives or run the SDK scripts/build_ffmpeg.sh first.' >&2
    exit 1
fi
SEXOS_FFMPEG=$(CDPATH='' cd -- "$SEXOS_FFMPEG" && pwd)
out=${2:-"$app_dir/../../target/streamtube"}
mkdir -p "$out"
out=$(CDPATH='' cd -- "$out" && pwd)
manifest=$(mktemp -d)
trap 'rm -rf "$manifest"' EXIT
python3 - "$manifest/Cargo.toml" "$app_dir" "$sdk" <<'PY'
import json
import sys
from pathlib import Path

manifest, app, sdk = map(Path, sys.argv[1:])
dependencies = [
    f'{name} = {{ path = {json.dumps(str(sdk / "crates" / name))}{features} }}'
    for name, features in [
        ("sex-app", ""), ("sex-pdx", ""), ("sex-image", ""),
        ("sex-media", ""), ("sex-fetch", ""), ("sex-youtube", ""),
        ("sex-theme", ', features = ["chrome"]'),
    ]
]
manifest.write_text(
    '[package]\nname = "streamtube"\nversion = "0.1.0"\nedition = "2024"\nbuild = ' +
    json.dumps(str(app / "build.rs")) + '\n[[bin]]\nname = "streamtube"\npath = ' + json.dumps(str(app / "src/main.rs")) +
    '\n[profile.release]\npanic = "abort"\nstrip = "symbols"\n'
    '[dependencies]\nserde_json = { version = "1", default-features = false, features = ["alloc"] }\nsha2 = { version = "0.10", default-features = false }\n' + '\n'.join(dependencies) + '\n'
)
PY
cd "$sdk"
for seed in ${SEX_LAYOUT_SEED:-0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19}; do
    SEX_LAYOUT_SEED="$seed" RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' cargo build --release \
        -Z json-target-spec -Z build-std=core,compiler_builtins,alloc \
        -Z build-std-features=compiler-builtins-mem --target "$sdk/x86_64-sex-app.json" \
        --target-dir "$out" --manifest-path "$manifest/Cargo.toml"
    if python3 "$sdk/scripts/key_bytes.py" "$out/x86_64-sex-app/release/streamtube"; then
        exit 0
    fi
done
exit 1
