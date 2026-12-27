#!/usr/bin/env bash
# Build a Linux release for GitHub Releases: an AppImage, a .deb, an .rpm and the bare
# executable. Nothing is uploaded. The AppImage and the executable update themselves from
# ZENLESS_UPDATE_REPO (owner/name), by default Baysul/zenless-launcher, so both are signed.
# Launchers up to 0.2.0 only know the executable, so keep publishing it.
#
# Needs jq, openssl, patchelf and mksquashfs. The other packaging tools are downloaded.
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
target_dir=$(jq -er '.target_directory' <<< "$metadata")
out=$target_dir/dist/$version
tools=$target_dir/release-tools

# Download a file unless it is already there, and check it either way.
fetch() { # url sha256 file
    if [[ ! -f $3 ]]; then
        curl --proto '=https' -fsSL --retry 3 -o "$3" "$1"
    fi
    if ! sha256sum --check --status <<< "$2  $3"; then
        rm -f "$3"
        echo "Unexpected checksum for $1" >&2
        exit 1
    fi
}
mkdir -p "$tools"
nfpm=2.49.2
fetch "https://github.com/goreleaser/nfpm/releases/download/v$nfpm/nfpm_${nfpm}_Linux_x86_64.tar.gz" \
    494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15 "$tools/nfpm-$nfpm.tar.gz"
tar -xzf "$tools/nfpm-$nfpm.tar.gz" -C "$tools" nfpm
# The start of every AppImage, which mounts the rest and runs it.
runtime=$tools/appimage-runtime-20251108
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$runtime"

unset CARGO_BUILD_TARGET
bin=$(cargo build --release --locked --message-format=json-render-diagnostics |
    jq -r 'select(.reason=="compiler-artifact" and .target.name=="zenless-launcher" and .executable!=null) | .executable')
rm -rf "$out"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Write and sign what launchers read to find and verify the update for one target.
sign() { # target
    local file=$out/zenless-launcher-$version-$1 manifest=$out/zenless-launcher-$1.json
    jq -n --arg version "$version" --arg target "$1" --argjson size "$(stat -c %s "$file")" \
        --arg sha256 "$(sha256sum "$file" | cut -d' ' -f1)" \
        '{version:$version,target:$target,size:$size,sha256:$sha256}' > "$manifest"
    openssl pkeyutl -sign -rawin -inkey "$key" -in "$manifest" -out "$manifest.sig"
}

install -m 755 "$bin" "$out/zenless-launcher-$version-$target"
sign "$target"

# The AppImage brings the libraries that a desktop may lack. They are found through the
# executable's own search path, because LD_LIBRARY_PATH would also reach Proton and the game.
app=$work/app
install -Dm755 "$bin" "$app/usr/bin/zenless-launcher"
patchelf --set-rpath '$ORIGIN/../lib' "$app/usr/bin/zenless-launcher"
for lib in liblzma.so.5 libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    path=$(ldd "$bin" | awk -v lib="$lib" '$1 == lib { print $3 }')
    install -Dm644 "$path" "$app/usr/lib/$lib"
    patchelf --set-rpath '$ORIGIN' "$app/usr/lib/$lib"
done
ln -s usr/bin/zenless-launcher "$app/AppRun"
install -m 644 packaging/zenless-launcher.desktop "$app/"
install -m 644 assets/icon/zenless-launcher-256.png "$app/zenless-launcher.png"
ln -s zenless-launcher.png "$app/.DirIcon"
mksquashfs "$app" "$work/app.squashfs" -root-owned -noappend -comp zstd -quiet -no-progress
appimage=$out/zenless-launcher-$version-x86_64.AppImage
cat "$runtime" "$work/app.squashfs" > "$appimage"
chmod 755 "$appimage"
sign x86_64.AppImage

for format in deb rpm; do
    VERSION=$version BIN=$bin "$tools/nfpm" package --config packaging/nfpm.yaml \
        --packager "$format" --target "$out/"
done
echo "Packaged v$version for $repo in $out"
