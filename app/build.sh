#!/bin/sh
# 맥 앱을 만들어 ~/Applications/pgdesk.app 에 둔다. Rust 와 Xcode 명령줄 도구가 필요하다.
set -eu
cd "$(dirname "$0")/.."
cargo build --release -p pgdesk-ui
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/pgdesk.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/icon.iconset"

swiftc -swift-version 5 -O app/main.swift -o "$app/Contents/MacOS/pgdesk-app" &
swiftc -swift-version 5 app/icon.swift -o "$work/icon"
"$work/icon" "$work/icon.png"
for s in 16 32 128 256 512; do
  sips -z $s $s "$work/icon.png" --out "$work/icon.iconset/icon_${s}x$s.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$work/icon.png" --out "$work/icon.iconset/icon_${s}x$s@2x.png" >/dev/null
done
iconutil -c icns "$work/icon.iconset" -o "$app/Contents/Resources/pgdesk.icns"
wait $!

cp target/release/pgdesk-ui "$app/Contents/MacOS/"
cat >"$app/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.pgdesk</string>
<key>CFBundleName</key><string>pgdesk</string>
<key>CFBundleExecutable</key><string>pgdesk-app</string>
<key>CFBundleIconFile</key><string>pgdesk</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.0.1</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
P
codesign --force --sign - "$app/Contents/MacOS/pgdesk-ui"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
mkdir -p "$HOME/Applications"
rm -rf "$HOME/Applications/pgdesk.app"
mv "$app" "$HOME/Applications/"
echo "$HOME/Applications/pgdesk.app"
