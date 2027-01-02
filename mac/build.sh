#!/bin/bash
# Builds dist/bashtab.app on a Mac:  mac/build.sh [debug|selftest]
# The release build runs on both Apple silicon and Intel. "selftest" is as fast
# as the release build, but can use its own window (SelfTest.swift).
set -euo pipefail
cd "$(dirname "$0")"

config=${1:-release}
archs=(arm64 x86_64)
flags=()
[[ $config == release ]] || archs=("$(uname -m)")
[[ $config == selftest ]] && config=release flags=(-Xswiftc -DDEBUG)

app=dist/bashtab.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# one processor at a time: `--arch` twice needs Xcode's build system, which
# can't run the build plugin in SwiftTerm
bins=()
for arch in "${archs[@]}"; do
  args=(-c "$config" --triple "$arch-apple-macosx13.0" --product bashtab --force-resolved-versions ${flags[@]+"${flags[@]}"})
  swift build "${args[@]}"
  bins+=("$(swift build "${args[@]}" --show-bin-path)/bashtab")
done
lipo -create "${bins[@]}" -output "$app/Contents/MacOS/bashtab"
[[ $config == release ]] && strip -x "$app/Contents/MacOS/bashtab"
cp ../recipes.txt Resources/ssh-tab.zsh "$app/Contents/Resources/"
# the terminal font (D2Coding with icons, under the SIL Open Font License)
fonts=.build/D2Coding-3.5.1.tar.xz
sum=acdc66f5df6e64a7e1d41f89930b163da5345cf45f7dd08e41a98da255002c95
if ! echo "$sum  $fonts" | shasum -a 256 -c - >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -fsSL --retry 3 https://github.com/ryanoasis/nerd-fonts/releases/download/v3.5.1/D2Coding.tar.xz -o "$fonts"
  echo "$sum  $fonts" | shasum -a 256 -c -
fi
mkdir "$app/Contents/Resources/Fonts"
tar xf "$fonts" -C "$app/Contents/Resources/Fonts" D2KodingLigatureNerdFont-Regular.ttf D2KodingLigatureNerdFont-Bold.ttf OFL.txt

# SwiftTerm is MIT licensed: its notice goes with the program
cp .build/checkouts/SwiftTerm/LICENSE "$app/Contents/Resources/SwiftTerm-LICENSE.txt"
cp Resources/Info.plist "$app/Contents/"

# the checkout is read-only, and xattr cannot clear the quarantine of such a file
chmod -R u+w "$app"

# the same version as the Windows program
version=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml | head -1)
for key in CFBundleShortVersionString CFBundleVersion; do
  /usr/libexec/PlistBuddy -c "Set :$key $version" "$app/Contents/Info.plist"
done

icons=$(mktemp -d)/bashtab.iconset
mkdir "$icons"
for size in 16 32 128 256; do
  sips -z $size $size ../icon.png --out "$icons/icon_${size}x$size.png" >/dev/null
done
sips -z 32 32 ../icon.png --out "$icons/icon_16x16@2x.png" >/dev/null
sips -z 64 64 ../icon.png --out "$icons/icon_32x32@2x.png" >/dev/null
sips -z 256 256 ../icon.png --out "$icons/icon_128x128@2x.png" >/dev/null
iconutil -c icns "$icons" -o "$app/Contents/Resources/bashtab.icns"

# Apple silicon runs only signed programs; "-" signs without an Apple account
# (sign.sh does, for a release); the rest is as strict as it is there
codesign --force --options runtime --entitlements bashtab.entitlements --sign - "$app"
codesign --verify --strict "$app"
echo "$PWD/$app ($version)"
