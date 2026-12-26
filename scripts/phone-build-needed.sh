#!/usr/bin/env bash
set -euo pipefail

# Prints "true" if the changes between two commits can affect the phone app on a platform,
# otherwise "false". CI uses it to skip the phone app jobs of pull requests that don't need them.
#
# Usage: ./scripts/phone-build-needed.sh <ios|android> <base-commit> <head-commit>

usage() {
  echo "Usage: $0 <ios|android> <base-commit> <head-commit>" >&2
  exit 2
}

[[ $# -eq 3 ]] || usage
platform="$1"
case "$platform" in
  # The UI tests of both phones run in the Android job.
  ios) other=(mobile/gen/android mobile/share/android mobile/ui-tests mobile/playwright.config.mjs scripts/check-android-bundle.py) ;;
  android) other=(mobile/gen/apple mobile/share/ios mobile/Info.ios.plist) ;;
  *) usage ;;
esac

cd "$(dirname "${BASH_SOURCE[0]}")/.."
base="$(git rev-parse --verify "$2^{commit}")"
head="$(git rev-parse --verify "$3^{commit}")"

# Everything the phone app is built from, except the files that every version bump changes.
changed="$(git diff --name-only --no-renames "$base" "$head" -- \
  mobile crates/kirja-core crates/kirja-capture .cargo \
  .github/workflows/ci.yml scripts/phone-build-needed.sh scripts/check-android-bundle.py \
  ':(exclude)mobile/tauri.conf.json' \
  ':(exclude,glob)**/*.md' \
  "${other[@]/#/:(exclude)}")"

if [[ -n "$changed" ]]; then
  printf '%s build needed, changed:\n%s\n' "$platform" "$changed" >&2
  echo true
  exit 0
fi

# Prints a file as it was in a commit, without the version of kirja itself. Other packages can have
# the same version number, so in Cargo.lock only kirja's own packages count.
without_version() {
  git show "$1:$2" | sed \
    -e '/^\[workspace\.package\]/,/^version = /s/^version = "[^"]*"/version = X/' \
    -e '/^name = ".*kirja.*"$/{n;s/^version = "[^"]*"/version = X/;}' \
    -e 's/^  "version": "[^"]*"/  "version": X/'
}

# Every PR bumps the version in these files, so only other changes in them count.
for file in Cargo.toml Cargo.lock mobile/tauri.conf.json; do
  before="$(without_version "$base" "$file")"
  after="$(without_version "$head" "$file")"
  if [[ "$before" != "$after" ]]; then
    echo "$platform build needed, changed beyond the version: $file" >&2
    echo true
    exit 0
  fi
done

echo "$platform build not needed" >&2
echo false
