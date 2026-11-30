#!/usr/bin/env bash
# Creates the self-signed code signing identity "winfer dev" in your login keychain, once.
#
# Why: macOS ties privacy permissions (Accessibility, Screen Recording, Calendars, the
# microphone) to an app's code signature. dev-app-macos.sh signs ad hoc without one, and an ad-hoc
# signature changes with every build, so macOS asks for Jarvis's permissions again after each
# build. Signed with this identity, the dev app and its desktop helper keep a stable signature
# and the permissions stay. dev-app-macos.sh picks it up by name.
#
# What it does: makes a 2048-bit RSA key and a certificate for code signing only (valid 10 years,
# never leaves this Mac), imports both into the login keychain with codesign allowed to use the
# key, and marks the certificate as trusted for code signing for your user (macOS asks for your
# password once for that). Nothing is sent anywhere. Running it again does nothing if the
# identity exists. To remove it: Keychain Access → login → My Certificates → "winfer dev".
set -euo pipefail

NAME="winfer dev"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

if security find-identity -v -p codesigning "$KEYCHAIN" 2>/dev/null | grep -q "\"$NAME\""; then
  echo "The code signing identity \"$NAME\" is already there; nothing to do."
  exit 0
fi
if security find-certificate -c "$NAME" "$KEYCHAIN" >/dev/null 2>&1; then
  echo "A certificate \"$NAME\" exists but isn't a valid code signing identity (not trusted, or" >&2
  echo "its key is missing). Delete it in Keychain Access (login → My Certificates) and run this again." >&2
  exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/cert.conf" <<CONF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CONF

# The system's LibreSSL writes a PKCS#12 that `security import` reads (OpenSSL 3's default
# encryption it doesn't).
OPENSSL=/usr/bin/openssl
"$OPENSSL" req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes -config "$TMP/cert.conf" \
  -keyout "$TMP/key.pem" -out "$TMP/cert.pem" 2>/dev/null
PASS="$(/usr/bin/openssl rand -hex 16)"
"$OPENSSL" pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -name "$NAME" -passout "pass:$PASS" -out "$TMP/id.p12"

echo "Importing \"$NAME\" into your login keychain…"
security import "$TMP/id.p12" -k "$KEYCHAIN" -P "$PASS" -T /usr/bin/codesign >/dev/null
echo "Trusting it for code signing (macOS asks for your password)…"
security add-trusted-cert -r trustRoot -p codeSign -k "$KEYCHAIN" "$TMP/cert.pem"

if security find-identity -v -p codesigning "$KEYCHAIN" | grep -q "\"$NAME\""; then
  echo "Done: scripts/dev-app-macos.sh now signs with \"$NAME\". The first build signed with it"
  echo "asks for the permissions once more; after that they stay."
else
  echo "The identity was imported but isn't listed as valid for code signing; check it in Keychain Access." >&2
  exit 1
fi
