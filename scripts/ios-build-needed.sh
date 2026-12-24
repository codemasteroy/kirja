#!/usr/bin/env bash
set -euo pipefail

# Prints "true" if the changes between two commits can affect the iPhone app, otherwise "false".
# CI uses it to skip the iOS build, because GitHub's macOS runners are often in short supply.
#
# Usage: ./scripts/ios-build-needed.sh <base-commit> <head-commit>

if [[ $# -ne 2 ]]; then
  echo "Usage: $0 <base-commit> <head-commit>" >&2
  exit 2
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."
base="$(git rev-parse --verify "$1^{commit}")"
head="$(git rev-parse --verify "$2^{commit}")"

# Everything the iOS build reads, except the files that every version bump changes.
changed="$(git diff --name-only --no-renames "$base" "$head" -- \
  mobile crates/kirja-core crates/kirja-capture .cargo \
  .github/workflows/ci.yml scripts/ios-build-needed.sh \
  ':(exclude)mobile/tauri.conf.json' \
  ':(exclude,glob)**/*.md' \
  ':(exclude)mobile/gen/android' \
  ':(exclude)mobile/share/android')"

if [[ -n "$changed" ]]; then
  printf 'iOS build needed, changed:\n%s\n' "$changed" >&2
  echo true
  exit 0
fi

# Prints a file as it was in a commit, without the version of kirja itself. Other packages can have
# the same version number, so in Cargo.lock only kirja's own packages count.
without_version() {
  git show "$1:$2" | sed \
    -e '/^\[workspace\.package\]/,/^version = /s/^version = .*/version = X/' \
    -e '/^name = ".*kirja.*"$/{n;s/^version = .*/version = X/;}' \
    -e 's/^  "version": .*/  "version": X,/'
}

# Every PR bumps the version in these files, so only other changes in them count.
for file in Cargo.toml Cargo.lock mobile/tauri.conf.json; do
  before="$(without_version "$base" "$file")"
  after="$(without_version "$head" "$file")"
  if [[ "$before" != "$after" ]]; then
    echo "iOS build needed, changed beyond the version: $file" >&2
    echo true
    exit 0
  fi
done

echo "iOS build not needed" >&2
echo false
