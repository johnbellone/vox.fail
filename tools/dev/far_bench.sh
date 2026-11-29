#!/usr/bin/env bash
# Rings against the ray-march: the same views on the same GPU, the far field off, as mesh rings,
# and ray-marched (docs/design/chunk-streaming.md §6, bead vox-cti.24). Each run is the real
# client in measurement mode (`VOX_FRAME_LOG`, bins/vox-client/src/lib.rs `measure`): vsync off,
# a warm-up, then N frames; it writes a CSV and a summary (median, p95, max frame ms, GPU ms of
# the passes where the adapter has timestamp queries, the tree build time, memory).
#
# Usage: tools/dev/far_bench.sh [out folder, /tmp/far_bench] [view names...]
#   FRAMES=600 WARMUP=6 tools/dev/far_bench.sh /tmp/far_bench void sea
# Needs a GPU and a display (or Mesa's software Vulkan, which says nothing about a real GPU).
set -euo pipefail
cd "$(dirname "$0")/../.."

out="${1:-/tmp/far_bench}"
shift || true
want=" $* "
frames="${FRAMES:-600}"
warmup="${WARMUP:-6}"

# name | level | commands (VOX_MEASURE_DO) | walk (VOX_WALK metres:seconds, or empty)
views=(
  "void_floor|void|goto:0:0:-22;look:0:-3|"
  "void_high|void|goto:0:60:0;look:0:-20|"
  "islands|islands|goto:0:40:0;look:0:-3|"
  "sea|sea|goto:0:30:0;look:90:-8|"
  "sea_walk|sea|goto:0:30:0;look:90:-8|8:0.5"
)
# label | environment
configs=(
  "off|VOX_FAR_FAR=0"
  "rings|VOX_FAR_MARCH=0"
  "march|VOX_FAR_MARCH=1"
  "march96|VOX_FAR_MARCH=1 VOX_FAR_MARCH_STEPS=96"
  "march_fp2|VOX_FAR_MARCH=1 VOX_FAR_FOOTPRINT_PX=2"
)

cargo build --release -p vox-server -p vox-client
mkdir -p "$out"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

port=7899
for view in "${views[@]}"; do
  IFS='|' read -r name level cmds walk <<<"$view"
  [[ "$want" != "  " && "$want" != *" $name "* ]] && continue
  port=$((port + 1))
  ./target/release/vox-server --listen "127.0.0.1:$port" --name "$level" --db "$scratch/$name.db" \
    --seed "data/levels/$level.json" --no-snapshots --trust-moves >"$scratch/$name.server.log" 2>&1 &
  server=$!
  sleep 2
  for cfg in "${configs[@]}"; do
    IFS='|' read -r label env <<<"$cfg"
    echo "== $name / $label"
    # shellcheck disable=SC2086
    env $env VOX_FRAME_LOG="$out/$name.$label.csv" VOX_FRAME_LABEL="$name/$label" VOX_FRAME_FRAMES="$frames" \
      VOX_FRAME_WARMUP="$warmup" VOX_MEASURE_DO="$cmds" ${walk:+VOX_WALK="$walk"} \
      timeout 600 ./target/release/vox-client --world "ws://127.0.0.1:$port/ws" --name Bench >"$scratch/$name.$label.log" 2>&1 \
      || { echo "  the client failed; last lines:" >&2; tail -n 8 "$scratch/$name.$label.log" >&2; }
    [[ -s "$out/$name.$label.csv.summary.txt" ]] && cat "$out/$name.$label.csv.summary.txt" || echo "  no summary" >&2
  done
  kill -INT "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
done
