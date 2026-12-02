#!/usr/bin/env bash
# Publish a release in one step:
#
#     ./publish.sh X.Y.Z [notes.md]      # notes default to GitHub's generated ones
#     ./publish.sh --dry-run X.Y.Z       # bump, test, build, then stop
#
# 1. bumps the version (Cargo.toml, Cargo.lock, docs/index.html)
# 2. runs the tests and builds signed + notarized packages (release.sh)
# 3. updates Casks/redbull.rb, commits, and pushes to main
# 4. creates the GitHub release with the packages
# 5. only once the published .dmg downloads back with the right checksum,
#    updates the Homebrew tap
#
# Needs: a clean checkout of origin/main, `gh` logged in, a Developer ID
# certificate and a notarytool profile (see release.sh).
set -euo pipefail
cd "$(dirname "$0")"

REPO="tsgates/redbull"
TAP="tsgates/homebrew-tap"
CASK="Casks/redbull.rb"

DRY=0
if [ "${1:-}" = "--dry-run" ]; then DRY=1; shift; fi
VERSION="${1:-}"
NOTES="${2:-}"
die () { echo "publish: $*" >&2; exit 1; }

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "usage: ./publish.sh [--dry-run] X.Y.Z [notes.md]"
[ -z "$NOTES" ] || [ -f "$NOTES" ] || die "notes file not found: $NOTES"
TAG="v$VERSION"

echo "==> Checking the checkout"
[ -z "$(git status --porcelain)" ] || die "working tree is not clean"
git fetch -q origin main --tags
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || die "HEAD is not origin/main"
! git rev-parse -q --verify "refs/tags/$TAG" >/dev/null || die "tag $TAG already exists"
gh auth status >/dev/null 2>&1 || die "gh is not logged in"
security find-identity -v -p codesigning | grep -q "Developer ID Application" \
    || die "no Developer ID Application certificate in the keychain"
xcrun notarytool history --keychain-profile "${NOTARY_PROFILE:-redbull}" >/dev/null 2>&1 \
    || die "no notarytool profile '${NOTARY_PROFILE:-redbull}' (see release.sh)"

echo "==> Bumping to $VERSION"
sed -i '' -E "1,/^version = /s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml
sed -i '' -E "s/\"softwareVersion\":\"[^\"]*\"/\"softwareVersion\":\"$VERSION\"/" docs/index.html

echo "==> Testing"
cargo test --quiet          # also rewrites Cargo.lock for the new version

./release.sh

echo "==> Checking the packages"
ARM_DMG="dist/Redbull-$VERSION-arm64.dmg"
INTEL_DMG="dist/Redbull-$VERSION-x86_64.dmg"
for dmg in "$ARM_DMG" "$INTEL_DMG"; do
    xcrun stapler validate -q "$dmg" || die "$dmg is not notarized"
done
ARM_SHA="$(shasum -a 256 "$ARM_DMG" | cut -d' ' -f1)"
INTEL_SHA="$(shasum -a 256 "$INTEL_DMG" | cut -d' ' -f1)"

sed -i '' -E \
    -e "s/^(  version )\".*\"/\1\"$VERSION\"/" \
    -e "s/(sha256 arm: +)\"[0-9a-f]+\"/\1\"$ARM_SHA\"/" \
    -e "s/(intel: +)\"[0-9a-f]+\"/\1\"$INTEL_SHA\"/" "$CASK"
grep -q "$ARM_SHA" "$CASK" && grep -q "$INTEL_SHA" "$CASK" || die "could not update $CASK"

if [ "$DRY" = 1 ]; then
    echo
    echo "==> Dry run: stopping before commit. Nothing was pushed or published."
    echo "    Review with 'git diff'; undo with 'git checkout -- .'"
    exit 0
fi

echo "==> Committing and pushing to main"
git commit -qam "$TAG"
SHA="$(git rev-parse HEAD)"
git push -q origin "$SHA:refs/heads/main"

echo "==> Creating GitHub release $TAG"
if [ -n "$NOTES" ]; then
    gh release create "$TAG" dist/* -R "$REPO" --target "$SHA" --title "$TAG" --notes-file "$NOTES"
else
    gh release create "$TAG" dist/* -R "$REPO" --target "$SHA" --title "$TAG" --generate-notes
fi

echo "==> Verifying the published download"
URL="https://github.com/$REPO/releases/download/$TAG/Redbull-$VERSION-arm64.dmg"
GOT="$(curl -fsSL "$URL" | shasum -a 256 | cut -d' ' -f1)"
[ "$GOT" = "$ARM_SHA" ] || die "published arm64 .dmg checksum mismatch; tap NOT updated"

echo "==> Updating the Homebrew tap"
BLOB="$(gh api "repos/$TAP/contents/$CASK" --jq .sha)"
gh api -X PUT "repos/$TAP/contents/$CASK" -f message="redbull $VERSION" \
    -f sha="$BLOB" -f content="$(base64 -i "$CASK")" --jq .commit.html_url

echo
echo "==> Published $TAG: https://github.com/$REPO/releases/tag/$TAG"
