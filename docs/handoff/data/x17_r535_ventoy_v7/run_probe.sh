#!/usr/bin/env bash
# One bounded v6 workload under Mesa's existing NVK push decoder.
set -euo pipefail
if [[ $# -ne 5 ]]; then
    echo 'usage: run_probe.sh PROBE ICD LIBEXEC OUTDIR control|copy' >&2
    exit 2
fi
probe=$1 icd=$2 libexec=$3 outdir=$4 mode=$5
if [[ $mode != control && $mode != copy ]]; then
    echo 'mode must be control or copy' >&2
    exit 2
fi
mkdir -p -- "$outdir"
chmod 700 -- "$outdir"
outdir=$(cd -- "$outdir" && pwd)
case "$mode" in
    control) args=(--no-copy) ;;
    copy) args=() ;;
esac
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
arm=/sys/kernel/debug/nouveau_r535_gpfifo_arm_v7
snapshot=/sys/kernel/debug/nouveau_r535_gpfifo_v7
kernel_capture=no
if [[ -w $arm && -r $snapshot ]]; then
    echo 1 > "$arm"
    kernel_capture=yes
elif [[ ${X17_REQUIRE_GPFIFO:-0} == 1 ]]; then
    echo 'v7 kernel GPFIFO debugfs files are missing' >&2
    exit 2
fi
set +e
timeout 25s env VK_DRIVER_FILES="$icd" NVK_DEBUG=push_dump \
    X17_EXEC_TRACE="$outdir/$mode-exec.txt" LD_PRELOAD="$libexec" \
    "$probe" "${args[@]}" 2>&1 | \
    python3 "$here/bound_stream.py" "$outdir/$mode-push.txt" \
        "$outdir/$mode-stream.json" --limit 524288
statuses=("${PIPESTATUS[@]}")
set -e
if [[ $kernel_capture == yes ]]; then
    echo 0 > "$arm"
    cat "$snapshot" > "$outdir/$mode-gpfifo.bin"
    python3 "$here/decode_gpfifo.py" "$outdir/$mode-gpfifo.bin" \
        > "$outdir/$mode-gpfifo.json"
fi
printf '%s\n' "${statuses[0]}" > "$outdir/$mode-exit.txt"
if [[ ${statuses[0]} -ne 0 || ${statuses[1]} -ne 0 ]]; then
    echo "probe/prefix collector failed: ${statuses[*]}" >&2
    exit 1
fi
validation=("$outdir/$mode-exec.txt" "$outdir/$mode-push.txt" "$outdir/$mode-stream.json")
if [[ $kernel_capture == yes ]]; then
    validation+=("$outdir/$mode-gpfifo.bin")
fi
python3 "$here/validate.py" "${validation[@]}" \
    > "$outdir/$mode-validation.json"
sha256sum "$outdir/$mode-"* > "$outdir/$mode-SHA256SUMS"
