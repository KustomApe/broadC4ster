#!/usr/bin/env bash
# Writes the cask and formula for release tag $1 into the Homebrew tap (default KustomApe/homebrew-tap).
#
#   scripts/homebrew-tap.sh v0.2.0            # needs dist/BroadC4ster-macos-arm64.zip.sha256 from scripts/package.sh
#   TAP=owner/homebrew-tap scripts/homebrew-tap.sh v0.2.0
#
# Uses `gh` (GH_TOKEN / TAP_TOKEN with write access to the tap). Files that are already current are left alone.
set -euo pipefail
cd "$(dirname "$0")/.."

TAG="${1:?usage: scripts/homebrew-tap.sh <tag>}"
TAP="${TAP:-KustomApe/homebrew-tap}"
REPO="${REPO:-KustomApe/broadC4ster}"
VERSION="${TAG#v}"
SHA="$(cat dist/BroadC4ster-macos-arm64.zip.sha256)"
REVISION="$(gh api "repos/$REPO/commits/$TAG" --jq .sha)"
[ -n "${TAP_TOKEN:-}" ] && export GH_TOKEN="$TAP_TOKEN"

render() {
    sed -e "s/@version@/$VERSION/g" -e "s/@sha256@/$SHA/g" -e "s/@tag@/$TAG/g" -e "s/@revision@/$REVISION/g" "$1"
}

publish() {
    local path="$1" content="$2" message="$3" sha current
    # A missing file answers 404 with an error body on stdout: keep the sha only if it is one.
    sha="$(gh api "repos/$TAP/contents/$path" --jq .sha 2>/dev/null || true)"
    [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || sha=""
    if [ -n "$sha" ]; then
        current="$(gh api "repos/$TAP/contents/$path" --jq .content | base64 --decode)"
        if [ "$current" = "$content" ]; then
            echo "$path in $TAP is already up to date"
            return
        fi
    fi
    local args=(--method PUT "repos/$TAP/contents/$path" -f "message=$message" -f "content=$(printf '%s\n' "$content" | base64)")
    [ -n "$sha" ] && args+=(-f "sha=$sha")
    gh api "${args[@]}" > /dev/null
    echo "Updated $path in $TAP"
}

publish Casks/broadc4ster.rb "$(render packaging/homebrew/Casks/broadc4ster.rb)" "broadc4ster $VERSION (cask)"
publish Formula/broadc4ster.rb "$(render packaging/homebrew/Formula/broadc4ster.rb)" "broadc4ster $VERSION (formula)"
