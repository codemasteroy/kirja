#!/usr/bin/env bash
set -euo pipefail

# kirja release helper:
# Promotes CHANGELOG.md [Unreleased] -> [X.Y.Z] - YYYY-MM-DD,
# bumps Cargo.toml, both tauri.conf.json files, and Cargo.lock,
# verifies the embedded changelog test, and optionally commits & tags vX.Y.Z.

usage() {
  cat <<'EOF'
Usage:
  ./scripts/release.sh <patch|minor|major|X.Y.Z> [options]

Options:
  --dry-run        Validate and preview changes without modifying files
  --prepare-only   Update files and Cargo.lock, skip git commit/tag (for Release PRs)
  --no-tag         Commit the version bump, skip creating the git tag
  --push           Push the commit and tag to origin after tagging
  --skip-tests     Skip running `cargo test -p kirja-desktop parses_embedded_changelog_and_app_info`
  -h, --help       Show this help message

Examples:
  ./scripts/release.sh patch --dry-run
  ./scripts/release.sh patch
  ./scripts/release.sh 0.2.0 --push
  ./scripts/release.sh minor --prepare-only
EOF
}

if [[ $# -lt 1 ]]; then
  usage >&2
  exit 1
fi

BUMP_ARG=""
DRY_RUN=false
PREPARE_ONLY=false
NO_TAG=false
DO_PUSH=false
SKIP_TESTS=false

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=true ;;
    --prepare-only) PREPARE_ONLY=true ;;
    --no-tag) NO_TAG=true ;;
    --push) DO_PUSH=true ;;
    --skip-tests) SKIP_TESTS=true ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "Error: unknown option '$arg'" >&2
      usage >&2
      exit 1
      ;;
    *)
      if [[ -n "$BUMP_ARG" ]]; then
        echo "Error: unexpected extra argument '$arg'" >&2
        usage >&2
        exit 1
      fi
      BUMP_ARG="$arg"
      ;;
  esac
done

if [[ -z "$BUMP_ARG" ]]; then
  echo "Error: missing version or bump kind (patch|minor|major|X.Y.Z)" >&2
  usage >&2
  exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

CARGO_TOML="Cargo.toml"
TAURI_CONF="src-tauri/tauri.conf.json"
MOBILE_CONF="mobile/tauri.conf.json"
CHANGELOG="CHANGELOG.md"

for f in "$CARGO_TOML" "$TAURI_CONF" "$MOBILE_CONF" "$CHANGELOG"; do
  if [[ ! -f "$f" ]]; then
    echo "Error: required file '$f' not found in $REPO_ROOT" >&2
    exit 1
  fi
done

# Read current [workspace.package] version from Cargo.toml
CURRENT_VERSION="$(awk '
  /^\[workspace\.package\]/ { in_wp=1; next }
  /^\[/ { in_wp=0 }
  in_wp && /^version[[:space:]]*=/ {
    gsub(/^version[[:space:]]*=[[:space:]]*"/, "")
    gsub(/".*$/, "")
    print
    exit
  }
' "$CARGO_TOML")"

if [[ -z "$CURRENT_VERSION" ]]; then
  echo "Error: could not read [workspace.package].version from $CARGO_TOML" >&2
  exit 1
fi

if [[ ! "$CURRENT_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Error: invalid current semver '$CURRENT_VERSION' in $CARGO_TOML" >&2
  exit 1
fi

# Read current version from src-tauri/tauri.conf.json
TAURI_VERSION="$(awk '
  /"version"[[:space:]]*:/ {
    gsub(/^.*"version"[[:space:]]*:[[:space:]]*"/, "")
    gsub(/".*$/, "")
    print
    exit
  }
' "$TAURI_CONF")"

if [[ "$TAURI_VERSION" != "$CURRENT_VERSION" ]]; then
  echo "Error: version mismatch between $CARGO_TOML ($CURRENT_VERSION) and $TAURI_CONF ($TAURI_VERSION)" >&2
  exit 1
fi

# Compute target version
BASE_VER="${CURRENT_VERSION%%-*}"
IFS='.' read -r CUR_MAJOR CUR_MINOR CUR_PATCH <<< "$BASE_VER"

case "$BUMP_ARG" in
  patch)
    TARGET_VERSION="${CUR_MAJOR}.${CUR_MINOR}.$((CUR_PATCH + 1))"
    ;;
  minor)
    TARGET_VERSION="${CUR_MAJOR}.$((CUR_MINOR + 1)).0"
    ;;
  major)
    TARGET_VERSION="$((CUR_MAJOR + 1)).0.0"
    ;;
  *)
    TARGET_VERSION="${BUMP_ARG#v}"
    ;;
esac

if [[ ! "$TARGET_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Error: invalid semver target '$TARGET_VERSION'" >&2
  exit 1
fi

if [[ "$TARGET_VERSION" == "$CURRENT_VERSION" ]]; then
  echo "Error: target version ($TARGET_VERSION) matches current version ($CURRENT_VERSION)" >&2
  exit 1
fi

TAG_NAME="v${TARGET_VERSION}"
RELEASE_DATE="$(date -u +%Y-%m-%d)"

# Verify tag does not already exist
if git rev-parse -q --verify "refs/tags/${TAG_NAME}" >/dev/null 2>&1; then
  echo "Error: git tag '${TAG_NAME}' already exists" >&2
  exit 1
fi

# Verify working tree is clean when committing/tagging
if [[ "$DRY_RUN" == "false" && "$PREPARE_ONLY" == "false" ]]; then
  if [[ -n "$(git status --porcelain)" ]]; then
    echo "Error: working tree has uncommitted changes. Commit or stash them first (or use --dry-run / --prepare-only)." >&2
    exit 1
  fi
fi

# Verify CHANGELOG.md has a non-empty [Unreleased] section and does not already have [TARGET_VERSION]
if grep -Fq "## [${TARGET_VERSION}]" "$CHANGELOG"; then
  echo "Error: $CHANGELOG already contains a section for [${TARGET_VERSION}]" >&2
  exit 1
fi

if ! grep -Fq "## [Unreleased]" "$CHANGELOG"; then
  echo "Error: $CHANGELOG is missing a '## [Unreleased]' heading" >&2
  exit 1
fi

UNRELEASED_NOTES="$(awk '
  index($0, "## [Unreleased]") == 1 { found=1; next }
  found && index($0, "## [") == 1 { exit }
  found { print }
' "$CHANGELOG")"

if ! printf '%s\n' "$UNRELEASED_NOTES" | grep -q '^- '; then
  echo "Error: '## [Unreleased]' in $CHANGELOG has no bullet items to release." >&2
  exit 1
fi

echo "kirja release plan:"
echo "  Current version : ${CURRENT_VERSION}"
echo "  Target version  : ${TARGET_VERSION} (tag: ${TAG_NAME})"
echo "  Release date    : ${RELEASE_DATE}"
echo "  Files to update : ${CHANGELOG}, ${CARGO_TOML}, ${TAURI_CONF}, ${MOBILE_CONF}, Cargo.lock"
echo ""
echo "Promoted release notes preview:"
echo "----------------------------------------"
printf '%s\n' "$UNRELEASED_NOTES" | sed '/./,$!d'
echo "----------------------------------------"

if [[ "$DRY_RUN" == "true" ]]; then
  echo ""
  echo "[dry-run] No files were modified."
  exit 0
fi

TMP_FILES=()
cleanup_tmp() {
  if (( ${#TMP_FILES[@]} > 0 )); then
    rm -f "${TMP_FILES[@]}"
  fi
}
trap cleanup_tmp EXIT

# 1. Promote ## [Unreleased] -> ## [TARGET_VERSION] - YYYY-MM-DD in CHANGELOG.md
tmp_changelog="$(mktemp)"
TMP_FILES+=("$tmp_changelog")
awk -v ver="$TARGET_VERSION" -v dt="$RELEASE_DATE" '
  !done && index($0, "## [Unreleased]") == 1 {
    print "## [Unreleased]"
    print ""
    print "## [" ver "] - " dt
    done=1
    next
  }
  { print }
' "$CHANGELOG" > "$tmp_changelog"
chmod 0644 "$tmp_changelog"
mv "$tmp_changelog" "$CHANGELOG"

# 2. Bump [workspace.package].version in Cargo.toml
tmp_cargo="$(mktemp)"
TMP_FILES+=("$tmp_cargo")
awk -v ver="$TARGET_VERSION" '
  /^\[workspace\.package\]/ { in_wp=1; print; next }
  /^\[/ { in_wp=0; print; next }
  in_wp && !done && /^version[[:space:]]*=/ {
    print "version = \"" ver "\""
    done=1
    next
  }
  { print }
' "$CARGO_TOML" > "$tmp_cargo"
chmod 0644 "$tmp_cargo"
mv "$tmp_cargo" "$CARGO_TOML"

# 3. Bump "version" in the desktop and phone app configuration
for conf in "$TAURI_CONF" "$MOBILE_CONF"; do
tmp_tauri="$(mktemp)"
TMP_FILES+=("$tmp_tauri")
awk -v ver="$TARGET_VERSION" '
  !done && /"version"[[:space:]]*:/ {
    sub(/"version"[[:space:]]*:[[:space:]]*"[^"]*"/, "\"version\": \"" ver "\"")
    done=1
  }
  { print }
' "$conf" > "$tmp_tauri"
chmod 0644 "$tmp_tauri"
mv "$tmp_tauri" "$conf"
done

# 4. Sync workspace crate versions in Cargo.lock (offline, zero external updates)
cargo update --workspace --offline

# 5. Verify embedded changelog + version test
if [[ "$SKIP_TESTS" == "false" ]]; then
  echo ""
  echo "Running embedded changelog & version verification test..."
  cargo test -p kirja-desktop parses_embedded_changelog_and_app_info
fi

if [[ "$PREPARE_ONLY" == "true" ]]; then
  echo ""
  echo "Prepared release ${TARGET_VERSION} (files updated, no commit/tag created)."
  exit 0
fi

git add "$CHANGELOG" "$CARGO_TOML" "$TAURI_CONF" "$MOBILE_CONF" Cargo.lock
git commit -m "chore(release): ${TAG_NAME}"

if [[ "$NO_TAG" == "false" ]]; then
  git tag -a "${TAG_NAME}" -m "Release ${TAG_NAME}"
fi

echo ""
echo "Created release commit for ${TAG_NAME}."
if [[ "$DO_PUSH" == "true" ]]; then
  if [[ "$NO_TAG" == "false" ]]; then
    git push origin HEAD --follow-tags
  else
    git push origin HEAD
  fi
  echo "Pushed ${TAG_NAME} to origin."
else
  if [[ "$NO_TAG" == "false" ]]; then
    echo "Next step: git push origin HEAD --follow-tags"
  else
    echo "Next step: git push origin HEAD"
  fi
fi
