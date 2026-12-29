#!/bin/sh
# Builds target/appimage/Goggles2Stream-<version>-x86_64.AppImage.
# Needs appimagetool on the PATH, or its path in $APPIMAGETOOL. It downloads the AppImage runtime, unless
# $APPIMAGE_RUNTIME is the path of one. No libraries are bundled: PipeWire, EGL, GL,
# Wayland/X11 and the NVIDIA driver come from the user's system.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/goggles-stream/Cargo.toml)
cargo build --release --locked -p goggles-stream
out=target/appimage
app=$out/AppDir
rm -rf "$out"
mkdir -p "$app/usr/bin"
install -m 755 target/release/goggles-stream "$app/usr/bin/"
strip "$app/usr/bin/goggles-stream"
cp packaging/linux/goggles2stream.desktop crates/goggles-stream/assets/goggles2stream.png LICENSE "$app/"
ln -s usr/bin/goggles-stream "$app/AppRun"
ARCH=x86_64 "${APPIMAGETOOL:-appimagetool}" ${APPIMAGE_RUNTIME:+--runtime-file "$APPIMAGE_RUNTIME"} "$app" "$out/Goggles2Stream-$version-x86_64.AppImage"
