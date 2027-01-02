"""Checks the secrets that sign.sh needs, in seconds and without a Mac.

Says which one is wrong, and never prints what is in them.
"""
import base64
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

NAMES = ["MAC_CERTIFICATE", "MAC_CERTIFICATE_PASSWORD", "NOTARY_KEY", "NOTARY_KEY_ID", "NOTARY_ISSUER_ID"]
env = {n: os.environ.get(n, "") for n in NAMES}
problems = []


def openssl(*args, data=None, password=None):
    return subprocess.run(["openssl", *args], input=data, capture_output=True,
                          env={**os.environ, "P12_PASSWORD": password or ""}, check=False)


def certificate():
    try:
        p12 = base64.b64decode("".join(env["MAC_CERTIFICATE"].split()), validate=True)
    except ValueError:
        return "MAC_CERTIFICATE is not base64"
    kind = openssl("asn1parse", "-inform", "DER", data=p12)
    if kind.returncode or b"pkcs7-data" not in kind.stdout:
        return "MAC_CERTIFICATE is not a .p12 file"
    password = env["MAC_CERTIFICATE_PASSWORD"].rstrip("\r\n")
    # -legacy: with the older ciphers that macOS writes
    for extra in (["-legacy"], []):
        found = openssl("pkcs12", *extra, "-nodes", "-passin", "env:P12_PASSWORD", data=p12, password=password)
        if not found.returncode:
            break
    if b"invalid password" in found.stderr or b"mac verify" in found.stderr.lower():
        if len(password) > 200:
            return "MAC_CERTIFICATE_PASSWORD is not a password: it is as long as a file"
        if password != password.strip():
            return "MAC_CERTIFICATE_PASSWORD has a space at its start or end"
        return "MAC_CERTIFICATE_PASSWORD is not the password of MAC_CERTIFICATE"
    if found.returncode:
        # OpenSSL's own words: they hold nothing of the file
        reasons = {line.split(":")[5] for line in found.stderr.decode(errors="replace").splitlines() if line.count(":") > 6}
        return "MAC_CERTIFICATE can't be read: " + ", ".join(sorted(reasons))
    if b"PRIVATE KEY" not in found.stdout:
        return "MAC_CERTIFICATE has no private key"
    subject = openssl("x509", "-noout", "-subject", data=found.stdout)
    if b"Developer ID Application" not in subject.stdout:
        return "MAC_CERTIFICATE is not a Developer ID Application certificate"
    if openssl("x509", "-noout", "-checkend", "0", data=found.stdout).returncode:
        return "MAC_CERTIFICATE has expired"
    return None


def raw_signature(der):
    """r and s of an ECDSA signature, 32 bytes each, as a JWT wants them."""
    at, out = 2, b""
    for _ in range(2):
        size = der[at + 1]
        out += der[at + 2:at + 2 + size].lstrip(b"\0").rjust(32, b"\0")
        at += 2 + size
    return out


def notary():
    def b64(data):
        return base64.urlsafe_b64encode(data).rstrip(b"=")

    now = int(time.time())
    head = {"alg": "ES256", "kid": env["NOTARY_KEY_ID"].strip(), "typ": "JWT"}
    body = {"iss": env["NOTARY_ISSUER_ID"].strip(), "iat": now, "exp": now + 600, "aud": "appstoreconnect-v1"}
    text = b64(json.dumps(head).encode()) + b"." + b64(json.dumps(body).encode())
    with tempfile.NamedTemporaryFile() as key:
        key.write(env["NOTARY_KEY"].strip().encode() + b"\n")
        key.flush()
        signed = openssl("dgst", "-sha256", "-sign", key.name, data=text)
    if signed.returncode:
        return "NOTARY_KEY is not the text of a .p8 file"
    token = (text + b"." + b64(raw_signature(signed.stdout))).decode()
    ask = urllib.request.Request("https://appstoreconnect.apple.com/notary/v2/submissions",
                                 headers={"Authorization": "Bearer " + token})
    try:
        urllib.request.urlopen(ask, timeout=30).close()
    except urllib.error.HTTPError as e:
        if e.code == 401:
            return "Apple does not know this key: NOTARY_KEY, NOTARY_KEY_ID and NOTARY_ISSUER_ID do not belong together"
        if e.code == 403:
            return "Apple refuses this key: an agreement is not accepted, or its access is too low"
        print(f"Apple answered {e.code}; going on")
    except OSError as e:
        print(f"Apple could not be asked ({e}); going on")
    return None


if not env["MAC_CERTIFICATE"]:
    print("::notice::no MAC_CERTIFICATE secret: the Mac app is not notarized")
    sys.exit()
missing = [n for n in NAMES if not env[n].strip()]
if missing:
    problems.append("secrets missing: " + ", ".join(missing))
if env["MAC_CERTIFICATE_PASSWORD"]:
    problems.append(certificate())
if all(env[n].strip() for n in NAMES[2:]):
    problems.append(notary())
problems = [p for p in problems if p]
for p in problems:
    print(f"::error::{p}")
if problems:
    sys.exit(1)
print("the secrets are good")
