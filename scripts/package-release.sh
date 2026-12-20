#!/usr/bin/env bash
# Build and sign a self-updating Linux release for GitHub Releases. Nothing is uploaded.
# The build installs updates from ZENLESS_UPDATE_REPO (owner/name), by default
# Baysul/zenless-launcher.
set -euo pipefail
if [[ $# != 1 || ! -f $1 ]]; then
    echo "Usage: $0 /path/to/ed25519-private.pem" >&2
    exit 2
fi
key=$(realpath "$1")
cd "$(dirname "$0")/.."
repo=${ZENLESS_UPDATE_REPO:-Baysul/zenless-launcher}
if [[ ! $repo =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]]; then
    echo "ZENLESS_UPDATE_REPO must look like owner/name." >&2
    exit 1
fi
target=x86_64-unknown-linux-gnu
if [[ $(rustc -vV | sed -n 's/^host: //p') != "$target" ]]; then
    echo "Build this package on $target." >&2
    exit 1
fi
# Ed25519 SubjectPublicKeyInfo header followed by the raw 32-byte public key.
der=$(openssl pkey -in "$key" -pubout -outform DER | od -An -v -tx1 | tr -d ' \n')
if [[ ! $der =~ ^302a300506032b6570032100([0-9a-f]{64})$ ]]; then
    echo "Expected an Ed25519 key." >&2
    exit 1
fi
export ZENLESS_UPDATE_KEY="${BASH_REMATCH[1]}"
export ZENLESS_UPDATE_REPO="$repo"
metadata=$(cargo metadata --format-version 1 --no-deps --locked)
version=$(jq -er '.packages[] | select(.name=="zenless-launcher") | .version' <<< "$metadata")
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Only stable launcher releases can be published." >&2
    exit 1
fi
out=$(jq -er '.target_directory' <<< "$metadata")/dist/$version
unset CARGO_BUILD_TARGET
bin=$(cargo build --release --locked --message-format=json-render-diagnostics |
    jq -r 'select(.reason=="compiler-artifact" and .target.name=="zenless-launcher" and .executable!=null) | .executable')
mkdir -p "$out"
artifact=$out/zenless-launcher-$version-$target
manifest=$out/zenless-launcher-$target.json
install -m 755 "$bin" "$artifact"
jq -n --arg version "$version" --arg target "$target" --argjson size "$(stat -c %s "$artifact")" \
    --arg sha256 "$(sha256sum "$artifact" | cut -d' ' -f1)" \
    '{version:$version,target:$target,size:$size,sha256:$sha256}' > "$manifest"
openssl pkeyutl -sign -rawin -inkey "$key" -in "$manifest" -out "$manifest.sig"
echo "Signed v$version for $repo in $out"
