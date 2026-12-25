#!/usr/bin/env bash
# Verify a PUBLISHED gust:os package the way a stranger would: pull its six components from
# the registry, check each signature, and hold them to the list of the files that were
# checked before publishing.
#
# This is the step that turns DD-OS-DELIVERY-001 from "implemented" into evidenced. A
# signature nobody outside has verified is not evidence, and a delivery invariant that
# only holds in our own build directory has not been delivered.
#
#   tools/verify-published-component.sh 0.11.0 path/to/checked.sha256
#
# The list lies in the artifact `gustos-package-<attempt>` that was examined and published. What the package may
# contain is said in one place only, `cargo xtask check gustos-package`.
#
# Requires: wkg, cosign, wasm-tools, cargo. XTASK names another way to start xtask.
set -euo pipefail

VERSION="${1:?usage: verify-published-component.sh <version> <checked.sha256>}"
LIST="${2:?usage: verify-published-component.sh <version> <checked.sha256>}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cp "$LIST" "$WORK/checked.sha256"

for file in fused-gustos exec-provider log-provider spawn-provider time-provider timer-provider; do
    pkg="gale-nano"
    [ "$file" = fused-gustos ] || pkg="gale-nano-${file%-provider}"
    ref="ghcr.io/pulseengine/${pkg}:${VERSION}"
    echo "==> $ref"
    wkg oci pull "$ref" -o "$WORK/$file.component.wasm"
    # keyless OIDC, must chain to this repo's workflow
    cosign verify "$ref" \
        --certificate-identity-regexp 'https://github.com/pulseengine/gale/.*' \
        --certificate-oidc-issuer https://token.actions.githubusercontent.com \
        >/dev/null
    echo "    pulled, signature OK"
    wasm-tools validate "$WORK/$file.component.wasm"
done

echo "==> the package holds the OS and nothing else, and is what was checked"
${XTASK:-cargo xtask} check gustos-package --module "$WORK"
echo "gust:os ${VERSION} verifies: pulled, signed, checked."
