#!/usr/bin/env bash
# Smoke host gate for the standalone fuzzing workspace and all fuzz targets.
# Verifies compilation and runs a deterministic bounded smoke run (-runs=64) per target.
# The workspace uses the repo-pinned nightly (rust-toolchain.toml), so plain
# `cargo fuzz` is used instead of `cargo +nightly` (no separate "nightly" alias
# required). A target that crashes, times out or exits non-zero fails the gate
# and leaves its artifact under fuzz/artifacts/<target>/ for triage.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "=== [fuzz.smoke.host.gate] Checking fuzz workspace ==="
if command -v cargo-fuzz >/dev/null 2>&1; then
    echo "cargo-fuzz detected: building fuzz targets with the repo-pinned nightly..."
    (cd "$ROOT_DIR" && cargo fuzz build)

    TARGETS=(
        fuzz_archive
        fuzz_docx_xlsx_ooxml
        fuzz_pdf
        fuzz_volumes
        fuzz_image
        fuzz_html_css
        fuzz_http_hpack
        fuzz_mail
        fuzz_font
        fuzz_torrent
        fuzz_kodi_xml
        fuzz_docx_office
        fuzz_xlsx_office
        fuzz_spreadeagle_xlsx_ods
        fuzz_assuit_docx
        fuzz_bodice_epub
        fuzz_gossip_feed
        fuzz_swingers_bencode
        fuzz_kaleidoscope_ext_package
        fuzz_kaleidoscope_ext_manifest
        fuzz_kaleidoscope_ext_dnr
        fuzz_burlesque_pptx
        fuzz_batik_psd
        fuzz_bt_gatt
        fuzz_bt_hid_touch
        fuzz_bt_hid_pointer
        fuzz_swingers_rpc
    )

    rm -rf "$ROOT_DIR/fuzz/corpus" "$ROOT_DIR/fuzz/artifacts"
    FAILED=()
    for t in "${TARGETS[@]}"; do
        echo "=== [fuzz.smoke.host.gate] Smoke run ($t, 64 runs) ==="
        mkdir -p "$ROOT_DIR/fuzz/corpus/$t"
        set +e
        (cd "$ROOT_DIR/fuzz" && cargo fuzz run "$t" "corpus/$t" "seeds/$t" -- -runs=64 -timeout=10) >/dev/null 2>&1
        status=$?
        set -e
        if [ "$status" -ne 0 ]; then
            echo "  $t: FAIL (exit $status; artifacts: $(ls "$ROOT_DIR/fuzz/artifacts/$t" 2>/dev/null || true))"
            FAILED+=("$t")
        else
            echo "  $t: PASS"
        fi
    done
    if [ "${#FAILED[@]}" -ne 0 ]; then
        echo "[fuzz.smoke.host.gate] FAILED targets: ${FAILED[*]}"
        exit 1
    fi
    rm -rf "$ROOT_DIR/fuzz/corpus" "$ROOT_DIR/fuzz/artifacts"
else
    echo "cargo-fuzz not detected in PATH; falling back to cargo check on fuzz crate..."
    cargo check --manifest-path "$ROOT_DIR/fuzz/Cargo.toml"
fi

echo "[fuzz.smoke.host.gate] PASS"
