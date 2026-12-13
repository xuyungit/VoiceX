#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release
node scripts/prepare-local.mjs "$@"
app="target/VoiceX Lab.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/voicex-gpui "$app/Contents/MacOS/"
cp -R target/release/transcribe-cpp "$app/Contents/Resources/"
identity="${LAB_SIGN_IDENTITY:-VoiceX Local Code Signing}"
for lib in "$app"/Contents/Resources/transcribe-cpp/*.dylib; do
    codesign --force --sign "$identity" --timestamp=none "$lib"
done
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.voicex.gpui-lab</string>
<key>CFBundleName</key><string>VoiceX Lab</string>
<key>CFBundleExecutable</key><string>voicex-gpui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>2</string>
<key>CFBundleShortVersionString</key><string>0.2.0</string>
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>在本机将语音转换为文字。原音不保存，文字仅保留在 VoiceX Lab。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign "$identity" --timestamp=none "$app"
codesign --verify --strict --verbose "$app"
