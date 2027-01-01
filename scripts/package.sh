#!/usr/bin/env bash
# Package an already-built native Lyra binary. Run on the target OS.
set -euo pipefail
[[ $# == 5 ]] || { echo 'usage: package.sh VERSION OS ARCH BINARY OUTPUT_DIR' >&2; exit 2; }
version=$1 os=$2 arch=$3 binary=$4 out=$5
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.]+)*$ ]] || exit 2
[[ -f $binary ]] || exit 2
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
name=lyra-$version-$os-$arch
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
case "$os-$arch" in
  macos-aarch64|macos-x86_64)
    app="$stage/Lyra.app/Contents"
    mkdir -p "$app/MacOS" "$app/Resources"
    install -m 755 "$binary" "$app/MacOS/lyra"
    install -m 644 "$root/icons/icon.icns" "$app/Resources/Lyra.icns"
    install -m 644 "$root/LICENSE" "$app/Resources/LICENSE"
    cp -R "$root/inject" "$root/ui" "$app/Resources/"
    cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.aphelion.lyra</string>
  <key>CFBundleName</key><string>Lyra</string>
  <key>CFBundleDisplayName</key><string>Lyra</string>
  <key>CFBundleExecutable</key><string>lyra</string>
  <key>CFBundleIconFile</key><string>Lyra.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>LSMinimumSystemVersion</key><string>15.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
  <key>CFBundleURLTypes</key><array><dict>
    <key>CFBundleURLName</key><string>dev.aphelion.lyra</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>CFBundleURLSchemes</key><array><string>lyra</string><string>ytmd</string></array>
  </dict></array>
</dict></plist>
PLIST
    plutil -lint "$app/Info.plist"
    codesign --force --sign - "$stage/Lyra.app"
    codesign --verify "$stage/Lyra.app"
    ln -s /Applications "$stage/Applications"
    hdiutil create -fs HFS+ -format UDZO -volname Lyra -srcfolder "$stage" "$out/$name.dmg"
    ;;
  linux-x86_64|linux-aarch64)
    deb_arch=amd64
    [[ $arch != aarch64 ]] || deb_arch=arm64
    usr="$stage/usr"
    install -Dm755 "$binary" "$usr/bin/lyra"
    mkdir -p "$usr/lib/lyra"
    mv "$usr/bin/lyra" "$usr/lib/lyra/lyra"
    ln -s ../lib/lyra/lyra "$usr/bin/lyra"
    cp -R "$root/inject" "$root/ui" "$usr/lib/lyra/"
    install -Dm644 "$root/LICENSE" "$usr/share/doc/lyra/copyright"
    for size in 32 128; do
      install -Dm644 "$root/icons/${size}x${size}.png" "$usr/share/icons/hicolor/${size}x${size}/apps/dev.aphelion.lyra.png"
    done
    mkdir -p "$usr/share/applications"
    cat > "$usr/share/applications/dev.aphelion.lyra.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Lyra
Comment=YouTube Music desktop player
Exec=lyra %U
Icon=dev.aphelion.lyra
Terminal=false
Categories=AudioVideo;Audio;Player;
MimeType=x-scheme-handler/lyra;x-scheme-handler/ytmd;
StartupWMClass=dev.aphelion.lyra
DESKTOP
    tar -C "$stage" -czf "$out/$name.tar.gz" usr
    mkdir "$stage/DEBIAN"
    cat > "$stage/DEBIAN/control" <<CONTROL
Package: lyra
Version: $version
Architecture: $deb_arch
Section: sound
Priority: optional
Maintainer: Aphelion HQ
Homepage: https://github.com/aphelionhq/lyra
Depends: libwebkit2gtk-4.1-0, libgtk-3-0, libayatana-appindicator3-1, libsecret-1-0, libx11-6, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-libav
Description: YouTube Music desktop player
CONTROL
    dpkg-deb --root-owner-group --build "$stage" "$out/$name.deb"
    ;;
  windows-x86_64)
    install -m 755 "$binary" "$stage/Lyra.exe"
    install -m 644 "$root/icons/icon.ico" "$stage/Lyra.ico"
    install -m 644 "$root/LICENSE" "$stage/LICENSE.txt"
    install -m 644 "$root/native/webview2/LICENSE.txt" "$stage/WebView2-LICENSE.txt"
    install -m 644 "$root/scripts/register-links.ps1" "$stage/Register-Links.ps1"
    cp -R "$root/inject" "$root/ui" "$stage/"
    python -c 'import shutil, sys; shutil.make_archive(sys.argv[1], "zip", sys.argv[2])' "$out/$name" "$stage"
    ;;
  *) echo "Unsupported package target: $os-$arch" >&2; exit 2 ;;
esac
