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
if [[ $(uname -m) == arm64 ]]; then
    engine=$(node --input-type=module -e 'import {prepareQwenEngine} from "../../scripts/prepare-qwen-engine.mjs"; console.log(prepareQwenEngine())')
    cp "$engine" "$app/Contents/MacOS/qwen-asr"
    codesign --force --sign "$identity" --timestamp=none "$app/Contents/MacOS/qwen-asr"
fi
for lib in "$app"/Contents/Resources/transcribe-cpp/*.dylib; do
    codesign --force --sign "$identity" --timestamp=none "$lib"
done
version=$(cargo metadata --locked --offline --format-version 1 --no-deps | node -p 'JSON.parse(require("fs").readFileSync(0,"utf8")).packages.find(p => p.name === "voicex-gpui").version')
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.voicex.gpui-lab</string>
<key>CFBundleName</key><string>VoiceX Lab</string>
<key>CFBundleExecutable</key><string>voicex-gpui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>32</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>默认在本机听写。选择云端识别后会将音频发送至所选的语音识别服务。使用全局热键可将文字输入当前应用。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign "$identity" --timestamp=none "$app"
codesign --verify --strict --verbose "$app"
