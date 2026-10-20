#!/usr/bin/env sh
# Cuts a release from main: bumps the version, commits and tags it. Pushing the tag makes CI
# build every target and publish the GitHub Release.
#
#   git checkout main && git pull        # after merging the dev -> main pull request
#   scripts/release.sh patch|minor|major
#   git push && git push origin vX.Y.Z
set -eu
cd "$(dirname "$0")/.."

part="${1:-}"
case "$part" in patch|minor|major) ;; *) echo "usage: scripts/release.sh patch|minor|major" >&2; exit 2 ;; esac
branch=$(git rev-parse --abbrev-ref HEAD)
if [ "$branch" != "main" ] && [ "${ALLOW_ANY_BRANCH:-}" != "1" ]; then
  echo "releases are cut from main (you're on $branch)" >&2
  exit 1
fi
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
git tag -a "v$next" -m "Session Warden v$next"
echo "v$current -> v$next, committed and tagged on $branch."
echo "Publish it with: git push && git push origin v$next"
echo "Then bring the version bump back to dev: git checkout dev && git merge main"
