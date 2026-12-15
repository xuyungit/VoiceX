#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
name="VoiceX Lab"
identifier=com.voicex.gpui-lab
build=release
exe=voicex-gpui
target="${CARGO_TARGET_DIR:-target}"
options=(--release)
case "${1:-}" in
    --dev|--release|--with-updater)
        name="VoiceX"
        identifier=com.voicex.app
        exe=VoiceX
        features=daily
        if [[ $1 == --with-updater ]]; then features+=,official-updater; fi
        options=(--features "$features")
        if [[ $1 == --dev ]]; then build=debug; else options+=(--release); fi
        shift
        output="$target/$build/VoiceX.app"
        ;;
    *) output="${1:-$target/VoiceX Lab.app}" ;;
esac
cargo build --locked "${options[@]}" --bin voicex-gpui
if [[ -e "$output" || -L "$output" ]]; then
    if [[ $# -gt 0 || -L "$output" ]] || [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$output/Contents/Info.plist") != "$identifier" ]]; then
        echo "Output already exists: $output" >&2
        exit 1
    fi
fi
# Stage a fresh bundle so renamed libraries and developer weights cannot
# survive a rebuild. Keep the previous build intact until verification succeeds.
parent=$(dirname "$output")
mkdir -p "$parent"
stage=$(mktemp -d "$parent/.voicex-build.XXXXXX")
trap 'if [[ ! -e "$stage/previous.app" ]]; then rm -rf "$stage"; fi' EXIT
app="$stage/$name.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp ../voicex-desktop/icons/icon.icns "$app/Contents/Resources/"
cp "$target/$build/voicex-gpui" "$app/Contents/MacOS/$exe"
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
<key>CFBundleIdentifier</key><string>$identifier</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleExecutable</key><string>$exe</string>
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
