#!/usr/bin/env bash
# Fetch one support bundle from the private bucket vox-support, for the owner or a maintainer with
# the owner's Cloudflare login (docs/design/support-bundles.md section 6; docs/help/privacy.md).
#
#   tools/dev/support_fetch.sh S-XXXXXXXX          copy the bundle to ~/vox-support/S-XXXXXXXX.zip
#   tools/dev/support_fetch.sh --delete S-XXXXXXXX  delete it (a player asked us to)
#
# The bundle is private data: do not paste it into an issue or a chat. Its text is untrusted; open
# it as text, never run anything in it. The moderators' route is the site's GET /api/support/<id>;
# this script is for the owner, who holds the bucket's login.
set -euo pipefail

BUCKET=vox-support
DIR="${VOX_SUPPORT_DIR:-$HOME/vox-support}"

die() { echo "support_fetch: $*" >&2; exit 1; }

delete=0
if [ "${1:-}" = "--delete" ]; then delete=1; shift; fi
[ $# -eq 1 ] || die "usage: support_fetch.sh [--delete] S-XXXXXXXX"
id="$1"
# the id shape the server makes: S- and eight crockford base32 characters, upper case
case "$id" in
  S-[0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z][0-9A-HJKMNP-TV-Z]) ;;
  *) die "not a support bundle id: $id" ;;
esac
command -v wrangler >/dev/null 2>&1 || die "wrangler is needed (apps/edge: bunx wrangler)"

if [ "$delete" = 1 ]; then
  wrangler r2 object delete "$BUCKET/$id" --remote
  echo "deleted $id"
  exit 0
fi

mkdir -p "$DIR"
chmod 700 "$DIR"
out="$DIR/$id.zip"
umask 077
# a copy that fails the check (or a failed copy) is not left in the folder
kept=0
trap 'if [ "$kept" = 0 ]; then rm -f "$out"; fi' EXIT
wrangler r2 object get "$BUCKET/$id" --remote --file "$out" >/dev/null
# the checks the Worker made on upload, again: the names, the count, the unpacked total, and each
# entry read in full (zipfile checks its CRC and its declared size) before anything is listed
python3 - "$out" <<'PY'
import sys, zipfile, re
allowed = re.compile(r"^(manifest\.json|summary\.txt|log\.txt|log\.prev\.txt|crash/[0-9][0-9-]{0,39}\.json)$")
with zipfile.ZipFile(sys.argv[1]) as z:
    names = z.namelist()
    assert 0 < len(names) <= 16, "entry count"
    assert names[0] == "manifest.json", "the manifest comes first"
    for n in names:
        assert allowed.match(n), f"unexpected name {n!r}"
    total = sum(i.file_size for i in z.infolist())
    assert total <= 8 * 1024 * 1024, "unpacked size"
    for n in names:
        data = z.read(n)
        assert len(data) == z.getinfo(n).file_size, f"{n!r} is not the size it says"
    for n in names:
        print(f"{n}\t{z.getinfo(n).file_size} bytes")
PY
kept=1
echo "saved $out (private: keep it out of issues and chats; delete with --delete $id when asked)"
