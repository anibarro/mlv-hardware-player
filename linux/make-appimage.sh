#!/bin/bash
# Builds the Linux download, one file for all distributions:
# linux/make-appimage.sh OUT.AppImage
# Needs Docker and Rust. Compiling happens in linux/Dockerfile.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$(realpath -m "$1")

if [ -z "${IN_CONTAINER:-}" ]; then
  mkdir -p target/linux "$(dirname "$out")"
  # The program that mounts and starts an AppImage.
  runtime=target/linux/runtime
  [ -f $runtime ] || curl -fsSL -o $runtime https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
  echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $runtime" | sha256sum -c --quiet
  cargo fetch --locked
  docker build -q -t mlv-player-linux linux
  rust=$(rustc --print sysroot)
  docker run --rm --network none -e IN_CONTAINER=1 -e OWNER="$(id -u):$(id -g)" \
    -v "$PWD:/src" -v "$(dirname "$out"):/out" -v "$rust:/rust:ro" -v "${CARGO_HOME:-$HOME/.cargo}/registry:/cargo/registry" \
    mlv-player-linux /src/linux/make-appimage.sh "/out/$(basename "$out")"
  exit
fi

export PATH=/rust/bin:$PATH CARGO_HOME=/cargo CARGO_TARGET_DIR=/src/target/linux
export RUSTFLAGS="--remap-path-prefix=/cargo=/build --remap-path-prefix=/src=/build"
cargo build --release --locked --offline --bin mlv-player

app=$(mktemp -d)
chmod 755 "$app"
cp target/linux/release/mlv-player linux/AppRun linux/mlv-player.desktop LICENSE THIRD-PARTY-LICENSES.txt "$app"
cp assets/icon.png "$app/mlv-player.png"
ln -s mlv-player.png "$app/.DirIcon"

# What the player loads and a small system may lack, with what those need in
# turn. The C library always comes from the system.
libs=/usr/lib/x86_64-linux-gnu
{
  for name in asound.so.2 vulkan.so.1 wayland-client.so.0 X11.so.6 X11-xcb.so.1 Xcursor.so.1 Xi.so.6 xkbcommon.so.0 xkbcommon-x11.so.0; do
    echo "$libs/lib$name"
    ldd "$libs/lib$name" | awk '$3 ~ "^/" { print $3 }'
  done
} | sort -u | grep -Ev '/(libc|libm|libdl|librt|libpthread)\.so' | while read -r lib; do
  name=$(basename "$lib")
  case $name in
    # These rely on each other's insides, so they must be of one version.
    libxkbcommon*) group=xkbcommon ;;
    libX11*) group=X11 ;;
    *) group=${name%%.so*} ;;
  esac
  mkdir -p "$app/lib/$group"
  cp -L "$lib" "$app/lib/$group/$name"
  package=$(dpkg -S "$(realpath "$lib")" | cut -d: -f1)
  mkdir -p "$app/licenses"
  cp "/usr/share/doc/$package/copyright" "$app/licenses/$package.txt"
done

rm -f "$1" "$1.files"
mksquashfs "$app" "$1.files" -root-owned -noappend -no-progress -b 1M -comp gzip >/dev/null
cat target/linux/runtime "$1.files" > "$1"
rm "$1.files"
chmod 755 "$1"
chown -R "$OWNER" "$1" target/linux
