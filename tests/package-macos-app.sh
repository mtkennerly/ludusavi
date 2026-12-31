#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
temp_dir=$(mktemp -d)
trap 'rm -rf "$temp_dir"' EXIT

fixture_binary="$temp_dir/ludusavi"
printf '#!/usr/bin/env bash\nprintf "fixture\\n"\n' > "$fixture_binary"
chmod +x "$fixture_binary"

staging_dir="$temp_dir/staging"
archive="$temp_dir/ludusavi-v1.2.3-mac.tar.gz"

bash "$repo_root/scripts/package-macos-app.sh" "$fixture_binary" 1.2.3 "$staging_dir" "$archive"

app="$staging_dir/Ludusavi.app"
plist="$app/Contents/Info.plist"

test -x "$app/Contents/MacOS/Ludusavi"
test -f "$app/Contents/Resources/Ludusavi.icns"
test ! -e "$staging_dir/ludusavi"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist")" = "Ludusavi"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")" = "com.mtkennerly.ludusavi"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" = "1.2.3"
test "$(tar --list --gzip --file="$archive" | /usr/bin/grep -x 'Ludusavi.app/Contents/MacOS/Ludusavi')" = "Ludusavi.app/Contents/MacOS/Ludusavi"

extracted_dir="$temp_dir/extracted"
mkdir "$extracted_dir"
tar --extract --gzip --file="$archive" --directory="$extracted_dir"
test -x "$extracted_dir/Ludusavi.app/Contents/MacOS/Ludusavi"
test ! -e "$extracted_dir/ludusavi"
