#!/usr/bin/env bash
# Puts a release's files on its GitHub release, and publishes it once every product it should
# hold is there. Run by the release workflows (steam.yml and servers.yml for v* tags, avatar.yml
# for avatar-v* tags, launcher.yml for launcher-v* tags).
#
#   tools/release/publish.sh <tag> "<product> ..." <file>...
#   e.g. tools/release/publish.sh v0.4.0 "vox-client vox-server" out/*
#
# A release on this repository is immutable once published (new files are refused, HTTP 422), so
# it is made as a draft, filled, and published only when each named product's
# <product>-<version>-SHA256SUMS.txt is on it. The version is the tag without its avatar- or launcher-
# prefix (avatar-v0.1.0 -> v0.1.0), as every file of a release is named. Two workflows filling one tag both name both
# products: the first leaves the draft, the second publishes. Their release jobs share a
# concurrency group (release-files-<tag>), so they never run this at the same moment. If one of
# them fails, the release stays a draft with what arrived: rerun the failed workflow, or publish
# it by hand on GitHub. A tag whose release is already published fails here: use a new tag.
#
# Needs gh, with GH_TOKEN and GH_REPO set.
set -euo pipefail

fail() { echo "publish: $*" >&2; exit 1; }
[[ $# -ge 3 ]] || fail "usage: publish.sh <tag> \"<product> ...\" <file>..."
tag="$1" need="$2"
shift 2
[[ "$tag" =~ ^((avatar|launcher)-)?v[A-Za-z0-9._-]+$ ]] || fail "odd tag: $tag"
for f in "$@"; do [[ -f "$f" ]] || fail "no file $f"; done

state="$(gh release view "$tag" --json isDraft --jq 'if .isDraft then "draft" else "published" end' 2>/dev/null || echo none)"
case "$state" in
  published) fail "the release $tag is already published, so its files can't change: use a new tag" ;;
  draft) echo "publish: filling the draft release $tag" ;;
  *) gh release create "$tag" --draft --verify-tag --title "$tag" --generate-notes ;;
esac
gh release upload "$tag" "$@" --clobber

version="${tag#avatar-}"
version="${version#launcher-}"
have="$(gh release view "$tag" --json assets --jq '.assets[].name')"
for p in $need; do
  if ! grep -qxF "$p-$version-SHA256SUMS.txt" <<<"$have"; then
    echo "publish: $tag stays a draft until $p's files are on it (its workflow publishes it then)"
    exit 0
  fi
done
gh release edit "$tag" --draft=false
echo "publish: $tag published"
