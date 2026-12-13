#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release
app="target/VoiceX Lab.app"
mkdir -p "$app/Contents/MacOS"
cp target/release/voicex-gpui "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.voicex.gpui-lab</string>
<key>CFBundleName</key><string>VoiceX Lab</string>
<key>CFBundleExecutable</key><string>voicex-gpui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>按住热键，验证录音电平。样件不保存或发送音频。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign "${LAB_SIGN_IDENTITY:-VoiceX Local Code Signing}" --timestamp=none "$app"
codesign --verify --strict --verbose "$app"
