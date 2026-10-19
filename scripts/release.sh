#!/usr/bin/env sh
# Bumps the version, commits and tags it. Pushing the tag makes CI publish the release binaries.
#
#   scripts/release.sh patch|minor|major
set -eu
cd "$(dirname "$0")/.."

part="${1:-}"
case "$part" in patch|minor|major) ;; *) echo "usage: scripts/release.sh patch|minor|major" >&2; exit 2 ;; esac
if [ -n "$(git status --porcelain)" ]; then
  echo "commit or stash your changes first" >&2
  exit 1
fi

current=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
IFS=. read -r major minor patch <<EOF
$current
EOF
case "$part" in
  major) major=$((major + 1)); minor=0; patch=0 ;;
  minor) minor=$((minor + 1)); patch=0 ;;
  patch) patch=$((patch + 1)) ;;
esac
next="$major.$minor.$patch"

# Only the package's own version line (the first one in [package]).
sed -i.bak "0,/^version = \"$current\"/s//version = \"$next\"/" Cargo.toml && rm -f Cargo.toml.bak
cargo update --workspace --quiet # writes the new version into Cargo.lock

git commit --quiet -am "Release v$next"
git tag -a "v$next" -m "Claude Warden v$next"
echo "v$current -> v$next, committed and tagged."
echo "Publish it with: git push && git push origin v$next"
