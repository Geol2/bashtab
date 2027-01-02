#!/bin/bash
# Signs dist/bashtab.app with a Developer ID and has Apple notarize it, so that
# it opens however it was downloaded. Used by GitHub Actions, with the secrets
#   MAC_CERTIFICATE           "Developer ID Application" with its key, .p12 in base64
#   MAC_CERTIFICATE_PASSWORD  the password of the .p12
#   NOTARY_KEY                App Store Connect API key, the text of the .p8
#   NOTARY_KEY_ID, NOTARY_ISSUER_ID
# Without them the app stays as build.sh left it. check_secrets.py tells which
# one is wrong.
set -euo pipefail
cd "$(dirname "$0")"

if [[ -z ${MAC_CERTIFICATE:-} ]]; then
  echo "::notice::no MAC_CERTIFICATE secret: the Mac app is not notarized"
  exit 0
fi

app=dist/bashtab.app
tmp=$(mktemp -d)
keychain=$tmp/sign.keychain-db
trap 'security delete-keychain "$keychain" 2>/dev/null || true; rm -rf "$tmp"' EXIT
umask 077
pass=$(uuidgen)
# written again, for macOS can't read every cipher that a .p12 can have
export P12_IN=${MAC_CERTIFICATE_PASSWORD%$'\n'} P12_OUT=$pass
base64 -D <<<"$MAC_CERTIFICATE" > "$tmp/given.p12"
/usr/bin/openssl pkcs12 -in "$tmp/given.p12" -nodes -passin env:P12_IN -out "$tmp/cert.pem"
/usr/bin/openssl pkcs12 -export -in "$tmp/cert.pem" -passout env:P12_OUT -out "$tmp/cert.p12"
printf '%s\n' "$NOTARY_KEY" > "$tmp/key.p8"

security create-keychain -p "$pass" "$keychain"
security set-keychain-settings -t 3600 "$keychain"
security unlock-keychain -p "$pass" "$keychain"
security import "$tmp/cert.p12" -k "$keychain" -P "$pass" -T /usr/bin/codesign >/dev/null
# Apple's certificate that vouches for it, which a .p12 need not contain
curl --proto '=https' --tlsv1.2 -fsSL --retry 3 https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer -o "$tmp/ca.cer"
security import "$tmp/ca.cer" -k "$keychain" >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" login.keychain-db
identity=$(security find-identity -p codesigning "$keychain" | awk '/Developer ID Application/ { print $2; exit }')
[[ -n $identity ]] || { echo "::error::MAC_CERTIFICATE has no Developer ID Application certificate with its key"; exit 1; }

codesign --force --options runtime --timestamp --entitlements bashtab.entitlements --keychain "$keychain" --sign "$identity" "$app"
codesign --verify --strict "$app"

ditto -ck --keepParent "$app" "$tmp/app.zip"
notary=(--key "$tmp/key.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID")
# only a release has to wait for as long as Apple takes
minutes=10
[[ ${GITHUB_REF:-} == refs/tags/* ]] && minutes=120
echo "signed; asking Apple at $(date +%T)"
xcrun notarytool submit "$tmp/app.zip" "${notary[@]}" --no-progress --output-format json > "$tmp/result.json" || { cat "$tmp/result.json"; exit 1; }
id=$(plutil -extract id raw "$tmp/result.json")
xcrun notarytool wait "$id" "${notary[@]}" --timeout "${minutes}m" || true
xcrun notarytool info "$id" "${notary[@]}" --output-format json > "$tmp/result.json"
status=$(plutil -extract status raw "$tmp/result.json")
echo "Apple at $(date +%T): $status"
if [[ $status == "In Progress" && ${GITHUB_REF:-} != refs/tags/* ]]; then
  echo "::warning::Apple is not done yet: this app is signed, but not notarized"
  exit 0
fi
if [[ $status != Accepted ]]; then
  xcrun notarytool log "$id" "${notary[@]}" || true
  echo "::error::Apple did not notarize the app"
  exit 1
fi
xcrun stapler staple "$app"
# what macOS asks before it opens a downloaded app
spctl --assess --type execute --verbose "$app" 2>&1 | grep -v origin=
