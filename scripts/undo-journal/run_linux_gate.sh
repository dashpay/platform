#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
    '') mode=endpoints ;;
    --full-n) mode=full-n ;;
    --smoke) mode=smoke ;;
    -h|--help)
        echo 'Usage: run_linux_gate.sh [--smoke | --full-n]'
        echo 'Set UNDO_OUT to choose the output directory (default: target/undo).'
        exit 0
        ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    echo 'Usage: run_linux_gate.sh [--smoke | --full-n]' >&2
    exit 2
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
cd -- "$script_dir/../.."
root=$(pwd -P)
os=$(uname -s)
if [ "$os" != Linux ] && { [ "$os" != Darwin ] || [ "$mode" != smoke ]; }; then
    echo 'Run calibration on Linux. Darwin supports --smoke only.' >&2
    exit 1
fi

for tool in git cargo rustc python3 cc c++ clang cmake make pkg-config; do
    if ! command -v "$tool" >/dev/null; then
        echo "Required tool missing: $tool. See scripts/undo-journal/README.md." >&2
        exit 1
    fi
done

export GIT_TERMINAL_PROMPT=0 PYTHONDONTWRITEBYTECODE=1
platform_base=25ddc9440154182f43fcfbddb79f9d318535cfe0
if ! git diff --quiet "$platform_base" -- . ':(exclude)scripts/undo-journal'; then
    echo "Platform sources must match $platform_base outside scripts/undo-journal." >&2
    exit 1
fi
export UNDO_OUT="${UNDO_OUT:-$root/target/undo}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
mkdir -p -- "$UNDO_OUT" "$CARGO_TARGET_DIR"
UNDO_OUT=$(cd -- "$UNDO_OUT" && pwd -P)
CARGO_TARGET_DIR=$(cd -- "$CARGO_TARGET_DIR" && pwd -P)
disk_space() {
    local available
    available=$(df -Pk "$1" | awk 'NR == 2 { print $4 }')
    if [ "$available" -lt "$(($2 * 1024 * 1024))" ]; then
        echo "Need at least $2 GiB free under $1" >&2
        exit 1
    fi
}
disk_space "$UNDO_OUT" 2
disk_space "$CARGO_TARGET_DIR" 10
disk_space "${TMPDIR:-/tmp}" 1

lock="$(git rev-parse --absolute-git-dir)/undo-journal-run"
if ! mkdir -- "$lock"; then
    echo 'This worktree already has a calibration running or a stale run lock.' >&2
    exit 1
fi
trap 'rmdir -- "$lock"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

logs=$(mktemp -d "$UNDO_OUT/logs.XXXXXX")
mkdir "$logs/db"
printf '# Linux Gate 1.3 calibration\n\nIncomplete. See %s/ for logs.\n' "${logs##*/}" > "$UNDO_OUT/LINUX_GATE_SUMMARY.md"
{
    printf 'Started UTC: '
    date -u +%FT%TZ
    printf 'Mode: %s\n' "$mode"
    printf 'Platform source: %s\n' "$platform_base"
    printf 'Harness HEAD: '
    git rev-parse HEAD
    printf 'Changes at launch:\n'
    git status --short
    printf '\nKernel:\n'
    uname -srmv
    printf '\nRust and Cargo:\n'
    rustc -Vv
    cargo -V
    printf '\nFilesystems (benchmark DB is under the output directory):\n'
    df -Pk "$logs/db" "$CARGO_TARGET_DIR" "${TMPDIR:-/tmp}"
    if [ "$os" = Linux ]; then
        printf '\nCPU:\n'
        lscpu
        printf '\nMemory:\n'
        awk '/^(MemTotal|MemAvailable|SwapTotal):/' /proc/meminfo
        printf '\nDisks (including NVMe, where present):\n'
        lsblk -e 7 -o NAME,TYPE,SIZE,ROTA,TRAN,MODEL
        printf '\nLoad before build:\n'
        cat /proc/loadavg
    else
        printf '\nDarwin smoke-test CPU and memory:\n'
        sysctl hw.model hw.ncpu hw.memsize machdep.cpu.brand_string
    fi
} > "$UNDO_OUT/host_info.txt"

python3 -u "$script_dir/build.py" 2>&1 | tee "$logs/build.log"
{
    printf '\nGroveDB HEAD: '
    git -C "$UNDO_OUT/grovedb" rev-parse HEAD
    printf '\nToolchain and revisions for this build:\n'
    awk '/^GroveDB |^Protobuf compiler:|Finished .*release/' "$logs/build.log"
    printf '\nLoad before benchmark:\n'
    uptime
} >> "$UNDO_OUT/host_info.txt"
cp "$UNDO_OUT/host_info.txt" "$logs/host_info.txt"
python3 -u "$script_dir/suite.py" "$UNDO_OUT" "$logs" "$mode" 2>&1 | tee "$logs/suite.log"
rmdir "$logs/db"
cp "$UNDO_OUT/LINUX_GATE_SUMMARY.md" "$UNDO_OUT/GATE_SERIES.csv" "$logs/"
printf 'Summary: %s/LINUX_GATE_SUMMARY.md\n' "$UNDO_OUT"
