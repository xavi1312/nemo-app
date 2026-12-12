#!/usr/bin/env bash
# Builds nemo-gui for macOS Apple Silicon and packages it as Nemo.app inside
# nemo-gui-aarch64-apple-darwin.dmg, and also as the update package the app
# downloads to update itself (nemo-gui-aarch64-apple-darwin.app.tar.xz), each
# with its .sha256 next to it.
#
#   tools/package-macos-gui.sh <output-dir>
#
# release.yml runs it through .github/workflows/package-gui-macos.yml, and it
# also works locally on a Mac with Xcode's command line tools. It uses only
# tools that ship with macOS and Xcode (codesign, hdiutil, plutil, shasum).
#
# The app has no Developer ID signature and is not notarized (SPEC.md,
# «Instalador»). It is signed ad hoc, which needs no Apple account: Apple
# Silicon only runs signed code, and signing the whole bundle also seals
# Info.plist and the resources.

set -euo pipefail

readonly TARGET=aarch64-apple-darwin
readonly BUNDLE_ID=io.github.xavi1312.nemo
readonly MIN_MACOS=11.0
readonly DMG_NAME=nemo-gui-$TARGET.dmg
readonly UPDATE_NAME=nemo-gui-$TARGET.app.tar.xz

if [ $# -ne 1 ]; then
  echo "usage: $0 <output-dir>" >&2
  exit 2
fi
if [ "$(uname -s)" != Darwin ]; then
  echo "error: this script only runs on macOS" >&2
  exit 1
fi

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)

cd "$root"
cargo build --release --locked -p nemo-gui --target "$TARGET"

# `cargo pkgid` prints `path+file:///…/crates/gui#nemo-gui@X.Y.Z`.
pkgid=$(cargo pkgid -p nemo-gui)
version=${pkgid##*@}
if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]]; then
  echo "error: cannot read the nemo-gui version from '$pkgid'" >&2
  exit 1
fi

staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT
volume=$staging/Nemo
app=$volume/Nemo.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

cp "target/$TARGET/release/nemo-gui" "$app/Contents/MacOS/nemo-gui"
cp crates/gui/assets/nemo.icns "$app/Contents/Resources/nemo.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Nemo</string>
  <key>CFBundleExecutable</key>
  <string>nemo-gui</string>
  <key>CFBundleIconFile</key>
  <string>nemo</string>
  <key>CFBundleIdentifier</key>
  <string>$BUNDLE_ID</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Nemo</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$version</string>
  <key>CFBundleVersion</key>
  <string>$version</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>LSMinimumSystemVersion</key>
  <string>$MIN_MACOS</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"

codesign --force --sign - "$app"
codesign --verify --strict "$app"

# The update package holds only Nemo.app (not the Applications shortcut).
# COPYFILE_DISABLE=1 keeps macOS metadata (AppleDouble `._` files) out of it:
# the app only accepts plain files and folders under Nemo.app/.
update=$out/$UPDATE_NAME
rm -f "$update" "$update.sha256"
COPYFILE_DISABLE=1 tar -C "$volume" -cJf "$update" Nemo.app
(cd "$out" && shasum -a 256 "$UPDATE_NAME" > "$UPDATE_NAME.sha256")

# The volume shows Nemo.app next to a shortcut to drag it onto.
ln -s /Applications "$volume/Applications"

dmg=$out/$DMG_NAME
rm -f "$dmg" "$dmg.sha256"
hdiutil create -quiet -volname Nemo -srcfolder "$volume" -fs HFS+ \
  -format UDZO -ov "$dmg"
hdiutil verify -quiet "$dmg"
(cd "$out" && shasum -a 256 "$DMG_NAME" > "$DMG_NAME.sha256")

echo "packaged Nemo $version: $dmg $update"
