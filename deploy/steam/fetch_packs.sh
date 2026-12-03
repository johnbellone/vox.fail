#!/usr/bin/env bash
# Fetches the official signed packs (data/packs/vox.signed and data/packs/vox-textures.signed) from
# vox.fail's /packs/ and lays them out in each depot folder the way the client reads them:
# <depot>/signed-packs/<pack id hex>/<logical path>, the logical paths being the manifest's entries
# (vox-world's pack_dir, packs.rs).
#
# The store names a file by its BLAKE3 hash and a signed manifest by its pack id (the BLAKE3 of the
# signed bytes), as `vox-pack upload` lays them out in R2 (bins/vox-pack/src/main.rs, upload_plan).
# The edge Worker serves exactly those two names under /packs/ (apps/edge/src/worker.ts). The
# fetched signed file must be byte for byte the committed one, and each depot folder is checked
# with `vox-pack verify --official`, so a wrong file fails here, not on a player's machine.
#
# Usage: deploy/steam/fetch_packs.sh [--dry-run] <depot folder>...   (run from anywhere)
#   --dry-run  prints the URLs it would fetch and the paths it would write, and fetches nothing.
#              It still reads the committed signed files and checks their signatures.
#   e.g. deploy/steam/fetch_packs.sh --dry-run steam/windows steam/linux
#
# Environment:
#   VOX_PACK         the vox-pack command (default: cargo run -q --locked -p vox-pack --)
#   VOX_PACKS_BASE   the packs URL (default https://vox.fail/packs). Only https is used; a
#                    loopback http:// URL is accepted for tests against a local server.
#
# A file the store does not have yet (HTTP 404) fails the run with its URL and what to do.
set -euo pipefail
cd "$(dirname "$0")/../.."

fail() { echo "fetch_packs: $*" >&2; exit 1; }

dry=0
if [[ "${1:-}" == "--dry-run" ]]; then dry=1; shift; fi
(( $# >= 1 )) || fail "usage: fetch_packs.sh [--dry-run] <depot folder>..."
depots=("$@")

# the official packs the client uses; their names are the repository's (data/packs/)
signed_files=(data/packs/vox.signed data/packs/vox-textures.signed)

read -r -a vox_pack <<< "${VOX_PACK:-cargo run -q --locked -p vox-pack --}"
base="${VOX_PACKS_BASE:-https://vox.fail/packs}"
base="${base%/}"
case "$base" in
  https://?*) proto='=https' ;;
  http://127.0.0.1:*|http://localhost:*) proto='=http' ;;
  *) fail "VOX_PACKS_BASE must be https:// (or a loopback http:// for tests): $base" ;;
esac

# the depots are wiped and filled: never the repository, the root, or a folder with a .. in it
repo="$(pwd -P)"
for d in "${depots[@]}"; do
  case "/$d/" in */../*) fail "refusing depot '$d': no .. in the path" ;; esac
  target="$(realpath -m -- "$d")"
  if [[ "$target" == "$repo" || "$target" == / || "$repo" == "$target"/* ]]; then
    fail "refusing depot '$d': that is the repository or a folder that holds it"
  fi
  if (( ! dry )) && [[ ! -d "$d" ]]; then fail "no depot folder $d (stage and unpack it first)"; fi
done

work=""
if (( ! dry )); then
  work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fetch-packs.XXXXXX")"
  trap 'rm -rf -- "$work"' EXIT
  mkdir -p "$work/blobs"
fi

# one GET to the store. Retries cover network and server errors; a 404 is not retried (the file is
# not uploaded). The size cap only keeps a wrong answer from filling the disk: it has slack, so a
# short error page still reaches the HTTP code, and the exact length is checked by vox-pack verify.
fetch_to() {
  local url="$1" file="$2" max="$3" code
  code="$(curl --proto "$proto" --tlsv1.2 -sS --retry 5 --retry-delay 3 --retry-all-errors \
    --max-filesize "$max" -o "$file" -w '%{http_code}' "$url")" || { rm -f -- "$file"; fail "could not fetch $url"; }
  case "$code" in
    200) ;;
    404) rm -f -- "$file"; fail "not on the store yet: $url (HTTP 404). Upload the official packs first (vox-pack upload, then its printed commands), then run this again." ;;
    *) rm -f -- "$file"; fail "$url answered HTTP $code" ;;
  esac
}

total_files=0
for signed in "${signed_files[@]}"; do
  [[ -f "$signed" ]] || fail "no $signed in the repository"
  "${vox_pack[@]}" verify --official "$signed" >/dev/null || fail "$signed does not verify against the official key"
  listing="$("${vox_pack[@]}" list "$signed")" || fail "vox-pack could not list $signed"
  name="$(awk '$1 == "pack" { print $2 }' <<< "$listing")"
  id="$(awk '$1 == "id" { print $2 }' <<< "$listing")"
  [[ "$id" =~ ^[0-9a-f]{64}$ ]] || fail "$signed: no pack id in the listing"
  count="$(awk '$1 == "entries" { print $2 }' <<< "$listing")"
  # an entry line is: path kind format px N bytes LEN HASH. Anything else in the listing is not an
  # entry, so the lines read must be exactly the count the listing gives.
  rows="$(awk '$0 ~ /^  / && NF == 8 && $6 == "bytes" { print $1 "\t" $7 "\t" $8 }' <<< "$listing")"
  read_count="$(awk 'NF' <<< "$rows" | wc -l)"
  [[ "$read_count" == "$count" ]] || fail "$signed: read $read_count entries of $count (a path with a space?)"

  echo "pack $name, id $id: $count files from $signed"
  # BSD wc pads its count with spaces; curl must get a bare number
  signed_bytes="$(wc -c < "$signed" | tr -d ' ')"
  if (( dry )); then
    echo "  fetch $base/$id (the signed file; must equal $signed)"
  else
    fetch_to "$base/$id" "$work/$id.signed" "$((signed_bytes + 65536))"
    cmp -s -- "$work/$id.signed" "$signed" || fail "$base/$id is not the committed $signed"
  fi

  while IFS=$'\t' read -r path len hash; do
    case "$path" in ""|/*|*..*) fail "$signed: a path that is not a relative file name: '$path'" ;; esac
    [[ "$hash" =~ ^[0-9a-f]{64}$ ]] || fail "$signed: $path has no hash"
    total_files=$((total_files + 1))
    if (( dry )); then
      echo "  fetch $base/$hash ($len bytes) for $path"
      for depot in "${depots[@]}"; do echo "    write $depot/signed-packs/$id/$path"; done
    elif [[ ! -f "$work/blobs/$hash" ]]; then
      fetch_to "$base/$hash" "$work/blobs/$hash" "$((len + 65536))"
    fi
  done <<< "$rows"

  for depot in "${depots[@]}"; do
    dest="$depot/signed-packs/$id"
    # a dry run printed each file's path above
    if (( dry )); then continue; fi
    # a fresh folder for this pack, so nothing from an older stage rides along
    rm -rf -- "$dest"
    mkdir -p "$dest"
    while IFS=$'\t' read -r path len hash; do
      mkdir -p -- "$(dirname -- "$dest/$path")"
      cp -- "$work/blobs/$hash" "$dest/$path"
    done <<< "$rows"
    # checks every file's length and hash against the signed manifest
    "${vox_pack[@]}" verify --official "$signed" "$dest" >/dev/null \
      || fail "$dest does not match $signed"
    echo "  laid out $dest ($count files, verified)"
  done
done

if (( dry )); then
  echo "dry run: $total_files files from $base for ${#depots[@]} depot(s); nothing fetched or written"
else
  echo "fetched and laid out $total_files files for ${#depots[@]} depot(s) from $base"
fi
