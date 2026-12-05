#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="$(mktemp -d "${TMPDIR:-/tmp}/sexos-display-tray.XXXXXX")"
trap 'rm -rf "$out"' EXIT

# Compile the real dispatch arm so the test also sees unconditional redraws
# added outside the change check.
python3 - "$out/dispatch.rs" <<'PY'
from pathlib import Path
import re
import sys

source = Path("servers/sexdisplay/src/main.rs").read_text()
arm, = re.finditer(
    r"^(?P<indent> +)sex_pdx::tray::OP_TRAY =>.*?(?=^(?P=indent)\S[^\n]* =>)",
    source, re.MULTILINE | re.DOTALL,
)
Path(sys.argv[1]).write_text("match msg.type_id {\n" + arm.group() + "_ => unreachable!()\n}")
PY

DISPLAY_TRAY_ARM="$out/dispatch.rs" rustc --edition=2021 -A dead_code \
    --test tests/display_tray_redraw.rs -o "$out/tray-redraw"
"$out/tray-redraw"
