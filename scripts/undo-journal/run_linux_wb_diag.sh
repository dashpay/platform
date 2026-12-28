#!/usr/bin/env bash
set -euo pipefail

mode=full
if [[ $# == 1 && $1 == --smoke ]]; then
    mode=smoke
elif [[ $# != 0 ]]; then
    echo "Usage: run_linux_wb_diag.sh [--smoke]" >&2
    exit 2
fi
os=$(uname -s)
if [[ $os != Linux && ! ( $os == Darwin && $mode == smoke ) ]]; then
    echo 'Use Linux for the full diagnostic. Darwin supports --smoke.' >&2
    exit 1
fi
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$script_dir/../.." && pwd -P)
export UNDO_OUT="${UNDO_OUT:-$root/../wb-diag-results}"
UNDO_OUT=$(python3 -c 'import os; print(os.path.realpath(os.environ["UNDO_OUT"]))')
cd "$root"
if [[ "$UNDO_OUT/" == "$root/"* ]] || { [[ -e "$UNDO_OUT" ]] && [[ ! -d "$UNDO_OUT" || -n $(ls -A "$UNDO_OUT") ]]; }; then
    echo 'Choose a new, empty UNDO_OUT outside the repository.' >&2
    exit 1
fi
export GIT_TERMINAL_PROMPT=0 PYTHONDONTWRITEBYTECODE=1 RUST_MIN_STACK=8388608
unset PYTHONOPTIMIZE ROCKSDB_INCLUDE_DIR ROCKSDB_LIB_DIR
base=25ddc9440154182f43fcfbddb79f9d318535cfe0
if ! git diff --quiet "$base" -- . ':(exclude)scripts/undo-journal'; then
    echo "Platform sources must match $base outside scripts/undo-journal." >&2
    exit 1
fi
mkdir -p "$UNDO_OUT"
mkdir "$UNDO_OUT/logs" "$UNDO_OUT/db"
{
    date -u +%FT%TZ
    printf 'Mode %s\nPlatform %s\nHarness ' "$mode" "$base"
    git rev-parse HEAD
    git status --short -- scripts/undo-journal
    uname -srmv
    rustc -Vv
    cargo -V
    python3 -V
    c++ --version
    df -Pk "$UNDO_OUT"
    if [[ $os == Linux ]]; then
        lscpu
        grep -E '^(MemTotal|MemAvailable|SwapTotal):' /proc/meminfo
        cat /proc/loadavg
    else
        sysctl hw.model hw.ncpu hw.memsize machdep.cpu.brand_string
    fi
} > "$UNDO_OUT/host_info.txt"
# Give the two phases one shared wall budget on the paid Linux sandbox.
run_phase() {
    if [[ $mode == full ]]; then
        local remaining=$((3540 - SECONDS))
        if (( remaining <= 0 )); then
            echo 'Diagnostic exceeded the 59-minute budget.' >&2
            return 124
        fi
        timeout --kill-after=15s "${remaining}s" python3 -u "$@"
    else
        python3 -u "$@"
    fi
}
SECONDS=0
run_phase "$script_dir/build_diag.py" 2>&1 | tee "$UNDO_OUT/logs/build.log"
{
    printf 'Build wall %ss\n' "$SECONDS"
    grep -E '^GroveDB |^Protobuf compiler:|^bench-' "$UNDO_OUT/logs/build.log"
    uptime
} >> "$UNDO_OUT/host_info.txt"
run_phase "$script_dir/wb_diag.py" "$UNDO_OUT" "$mode" 2>&1 | tee "$UNDO_OUT/logs/run.log"
for file in WB_TRACE.csv RESERVE_AB.csv DIAG_SUMMARY.md host_info.txt; do
    test -s "$UNDO_OUT/$file"
done
printf 'Total wall %ss. Report in %s/DIAG_SUMMARY.md\n' "$SECONDS" "$UNDO_OUT"
