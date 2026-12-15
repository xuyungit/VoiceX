#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release --bin voicex-gpui
output="${1:-target/VoiceX Lab.app}"
if [[ -e "$output" || -L "$output" ]]; then
    if [[ $# -gt 0 || -L "$output" ]] || [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$output/Contents/Info.plist") != com.voicex.gpui-lab ]]; then
        echo "Output already exists: $output" >&2
        exit 1
    fi
fi
# Stage a fresh bundle so renamed libraries and developer weights cannot
# survive a rebuild. Keep the previous Lab intact until verification succeeds.
parent=$(dirname "$output")
mkdir -p "$parent"
stage=$(mktemp -d "$parent/.voicex-build.XXXXXX")
trap 'if [[ ! -e "$stage/previous.app" ]]; then rm -rf "$stage"; fi' EXIT
app="$stage/VoiceX Lab.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp ../voicex-desktop/icons/icon.icns "$app/Contents/Resources/"
cp "${CARGO_TARGET_DIR:-target}/release/voicex-gpui" "$app/Contents/MacOS/"
node scripts/prepare-local.mjs --app "$app"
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
IFS=. read -r major minor patch <<< "$version"
build_number=$((major * 10000 + minor * 100 + patch))
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.voicex.gpui-lab</string>
<key>CFBundleName</key><string>VoiceX Lab</string>
<key>CFBundleExecutable</key><string>voicex-gpui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>CFBundleVersion</key><string>$build_number</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>默认在本机听写。选择云端识别后会将音频发送至所选的语音识别服务。使用全局热键可将文字输入当前应用。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign "$identity" --timestamp=none "$app"
codesign --verify --strict --verbose "$app"
if [[ -e "$output" ]]; then mv "$output" "$stage/previous.app"; fi
if ! mv "$app" "$output"; then
    if [[ -e "$stage/previous.app" ]]; then mv "$stage/previous.app" "$output"; fi
    exit 1
fi
rm -rf "$stage"
trap - EXIT
