#!/bin/sh
# Builds "Photo Search.app", with its icon and licenses, and prints where it is.
#
#   scripts/bundle.sh                                    signed only for this Mac
#   SIGN_IDENTITY="Developer ID Application" …           signed for others, as releases are
#   VERSION=0.2.0 BUILD=12 …                             otherwise the version in app/Cargo.toml, and 0
#   PROFILE=quick …                                      builds faster, for trying the bundle
#
# It needs cargo-about: cargo install cargo-about --locked --features cli
set -eu
cd "$(dirname "$0")/.."

version=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' app/Cargo.toml | head -1)}
build=${BUILD:-0}
profile=${PROFILE:-release}
identity=${SIGN_IDENTITY:--}
out="target/$profile"
app="$out/Photo Search.app"

cargo about --version > /dev/null 2>&1 || {
  echo "cargo-about is missing: cargo install cargo-about --locked --features cli" >&2
  exit 1
}
cargo build --locked --profile "$profile" -p rclip-mac >&2

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/Licenses"
cp "$out/rclip-mac" "$app/Contents/MacOS/"
sed -e "s/__VERSION__/$version/" -e "s/__BUILD__/$build/" app/bundle/Info.plist > "$app/Contents/Info.plist"
cp app/icon/AppIcon.icns app/bundle/Credits.html "$app/Contents/Resources/"

licenses="$app/Contents/Resources/Licenses"
cp app/bundle/licenses/*.txt "$licenses/"
cp app/fonts/Iosevka-LICENSE.txt "$licenses/Iosevka.txt"
cp vendor/rclip/vendor/libraw/COPYRIGHT "$licenses/LibRaw.txt"
cp vendor/rclip/vendor/libraw/LICENSE.CDDL "$licenses/LibRaw, CDDL 1.0.txt"
cargo about generate --locked --fail -m app/Cargo.toml -c about.toml -o "$licenses/Rust packages.html" \
  app/bundle/licenses.hbs >&2

# Notarization needs the hardened runtime and a timestamp from Apple, which only a real identity can get.
if [ "$identity" = - ]; then timestamp=--timestamp=none; else timestamp=--timestamp; fi
codesign --force --options runtime "$timestamp" --sign "$identity" "$app" >&2
codesign --verify --strict "$app" >&2
echo "$PWD/$app"
