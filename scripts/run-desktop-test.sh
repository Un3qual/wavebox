#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
target_dir=${CARGO_TARGET_DIR:-"$PWD/target"}
cargo build --locked --target-dir "$target_dir" --features desktop --bin wavebox

# Use one bundle outside the checkout so Computer Use can find it across worktrees.
user_temp="$(getconf DARWIN_USER_TEMP_DIR)"
bundle="${user_temp%/}/wavebox-computer-use/Wavebox.app"
mkdir -p "$bundle/Contents/MacOS"

cat > "$bundle/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>app.wavebox.preview</string>
    <key>CFBundleName</key>
    <string>Wavebox</string>
    <key>CFBundleDisplayName</key>
    <string>Wavebox</string>
    <key>CFBundleExecutable</key>
    <string>wavebox</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>NSLocalNetworkUsageDescription</key>
    <string>Wavebox listens for nearby DJ equipment when you choose Find DJ Link devices.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>Wavebox captures the audio input pair you select for external mixer recordings.</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

executable=$(mktemp "$bundle/Contents/MacOS/wavebox.XXXXXX")
trap 'rm -f "$executable"' EXIT
cp "$target_dir/debug/wavebox" "$executable"
chmod 755 "$executable"
mv -f "$executable" "$bundle/Contents/MacOS/wavebox"

open -n "$bundle" --args "$@"
