#!/usr/bin/env bash
# The studio intro lab (docs/design/studio-intro.md): records each candidate "Machine Ink"
# intro (bins/vox-client/examples/intro_*.rs), drawn by the real engine at a fixed 30 frames a
# second, into target/intro-lab/<name>.mp4 with its sound cues (real recordings from
# assets/sounds) mixed in, and a contact sheet of eight frames, target/intro-lab/<name>.sheet.png.
#
# Usage: tools/dev/intro_lab.sh [names...]
#   e.g. tools/dev/intro_lab.sh ink_drop plotter     (default: every candidate, not the template
#   or the shader demos, fx_*)
#
# Needs a GPU (or Mesa's software Vulkan, as in .github/workflows/visual.yml) and ffmpeg.
set -euo pipefail
cd "$(dirname "$0")/../.."

out=target/intro-lab
names=("$@")
if [[ ${#names[@]} -eq 0 ]]; then
  for f in bins/vox-client/examples/intro_*.rs; do
    n="$(basename "$f" .rs)"
    n="${n#intro_}"
    # the template and the shader demos (fx_*) only when named
    [[ "$n" == template || "$n" == fx_* ]] || names+=("$n")
  done
fi

# one at a time, so a candidate that fails to build is left out and the others still record
built=()
for n in "${names[@]}"; do
  if cargo build --release -p vox-client --example "intro_$n"; then
    built+=("$n")
  else
    echo "  $n did not build; left out" >&2
  fi
done
mkdir -p "$out"

for n in "${built[@]}"; do
  dir="$out/$n"
  rm -rf "$dir"
  mkdir -p "$dir"
  echo "recording $n"
  if ! INTRO_CAPTURE="$dir" timeout 600 "target/release/examples/intro_$n" >"$dir/log.txt" 2>&1; then
    echo "  $n failed; its last lines:" >&2
    tail -n 20 "$dir/log.txt" >&2
    continue
  fi
  frames=$(find "$dir" -name 'f*.png' | wc -l)
  if [[ $frames -eq 0 ]]; then
    echo "  $n wrote no frames; left out" >&2
    continue
  fi

  # the cues: each sound delayed to its moment, at its volume, mixed, padded to the video's end
  inputs=()
  filters=""
  labels=""
  i=1
  if [[ -s "$dir/cues.txt" ]]; then
    while read -r at path volume; do
      [[ -f "assets/$path" ]] || { echo "  no sound assets/$path; left out" >&2; continue; }
      ms=$(awk -v t="$at" 'BEGIN { printf "%d", t * 1000 }')
      inputs+=(-i "assets/$path")
      filters+="[$i:a]adelay=delays=$ms:all=1,volume=$volume[a$i];"
      labels+="[a$i]"
      i=$((i + 1))
    done <"$dir/cues.txt"
  fi
  if [[ $i -gt 1 ]]; then
    ffmpeg -loglevel error -y -framerate 30 -i "$dir/f%05d.png" "${inputs[@]}" \
      -filter_complex "${filters}${labels}amix=inputs=$((i - 1)):duration=longest:normalize=0,apad[a]" \
      -map 0:v -map "[a]" -shortest -c:v libx264 -pix_fmt yuv420p -crf 18 -c:a aac -b:a 160k "$out/$n.mp4"
  else
    ffmpeg -loglevel error -y -framerate 30 -i "$dir/f%05d.png" -c:v libx264 -pix_fmt yuv420p -crf 18 "$out/$n.mp4"
  fi

  # eight frames spread evenly from the first to the last, for a look at a glance
  pick=""
  for k in 0 1 2 3 4 5 6 7; do
    pick+="${pick:++}eq(n\,$((k * (frames - 1) / 7)))"
  done
  ffmpeg -loglevel error -y -i "$dir/f%05d.png" -vf "select='$pick',scale=480:-1,tile=4x2" -frames:v 1 "$out/$n.sheet.png"
  echo "  $out/$n.mp4 ($frames frames), $out/$n.sheet.png"
done
