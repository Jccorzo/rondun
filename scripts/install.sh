#!/bin/sh
# Installs rondun on macOS (Apple silicon) or Linux (x86_64):
#
#   curl -fsSL https://<domain>/install.sh | sh
#   curl -fsSL https://<domain>/install.sh | sh -s -- --version 1.2.3
#
# Steps:
#
# 1. Pick the build for this system from `uname -sm`.
# 2. Read the newest version from <base>/download/latest, or take --version.
# 3. Download that version's list, <base>/download/<version>/versions.json, and its signature,
#    and refuse both unless the signature is the release key's (ed25519, the key the updater
#    checks with; release.conf's UPDATE_KEY). With OpenSSL 3 if it is here, else with Perl,
#    which every Mac has. With neither, nothing is installed.
# 4. Download the command and, on a Mac, the desktop app, from <base>/download/<version>/, and
#    refuse each unless its size and SHA-256 are the ones the signed list gives.
# 5. Put the command in ~/.rondun/bin/rondun (where hooks and updates find it) and link
#    ~/.local/bin/rondun to it; on a Mac, put rondun.app in ~/Applications. Each is moved into
#    place whole, by rename, so a half download or a crash never leaves a broken one. Running
#    this again installs the version it names over the old one.
#
# It changes no shell profile: if ~/.local/bin isn't on your PATH, it says how to add it.
#
# Environment: RONDUN_VERSION (as --version), RONDUN_HOME (default ~/.rondun),
# RONDUN_DOWNLOAD_BASE (a mirror, or a test server on this machine), RONDUN_VERIFY_WITH
# (openssl or perl, to pick the signature check; for tests).
#
# Needs sh, curl or wget, tar with gzip, sha256sum or shasum, and OpenSSL 3 or Perl.
set -eu

# Filled from crates/release/src/release.conf when a release publishes this file.
DOWNLOAD_BASE="${RONDUN_DOWNLOAD_BASE:-@DOWNLOAD_BASE@}"
UPDATE_KEY="@UPDATE_KEY@"

say() { printf 'rondun install: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

version="${RONDUN_VERSION:-}"
while [ $# -gt 0 ]; do
  case $1 in
    --version) [ $# -ge 2 ] || die "--version needs a value, such as 1.2.3"; version=$2; shift 2 ;;
    --version=*) version=${1#--version=}; shift ;;
    -h|--help) sed -n '2,29p' "$0" 2>/dev/null || true; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

case $DOWNLOAD_BASE in @*|*.invalid|*.invalid/*|'')
  die "this copy of install.sh wasn't filled in by a release; use the one on the product's site" ;;
esac
DOWNLOAD_BASE=${DOWNLOAD_BASE%/}
case $UPDATE_KEY in
  @*|'') die "this copy of install.sh has no release key, so it can't check what it downloads" ;;
esac
case $UPDATE_KEY in
  *[!0-9a-f]*) die "the release key in this install.sh isn't hex" ;;
esac
[ ${#UPDATE_KEY} -eq 64 ] || die "the release key in this install.sh isn't 32 bytes"

# 1. The build.
case "$(uname -s)" in
  Darwin) os=apple-darwin ;;
  Linux) os=unknown-linux-musl ;;
  MINGW*|MSYS*|CYGWIN*) die "there is no Windows build in the beta yet" ;;
  *) die "no build for $(uname -s); the beta has builds for macOS and Linux" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) die "no build for $(uname -m); the beta has builds for Apple silicon Macs and x86_64 Linux" ;;
esac
# Rosetta: a shell translated to x86_64 on an arm64 Mac still gets the arm64 build.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] &&
  [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  arch=aarch64
fi
target="$arch-$os"

# Downloads: curl, else wget. HTTPS only, except a test server on this machine.
fetch() { # url file
  proto='=https'
  case $1 in http://127.0.0.1[:/]*|http://localhost[:/]*) proto='=http,https' ;; esac
  if command -v curl >/dev/null 2>&1; then
    curl --proto "$proto" --tlsv1.2 -fsSL --retry 2 --connect-timeout 10 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    case $proto in *http,*) wget -q -O "$2" "$1" ;; *) wget -q --https-only -O "$2" "$1" ;; esac
  else
    die "needs curl or wget"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v openssl >/dev/null 2>&1; then openssl dgst -sha256 -r "$1" | cut -d' ' -f1
  else die "needs sha256sum, shasum or openssl"
  fi
}

size_of() { wc -c < "$1" | tr -d ' '; }

# Hex to bytes, with no xxd: awk writes octal escapes and printf reads them.
unhex() { # hex file
  # The escapes are the format on purpose.
  # shellcheck disable=SC2059
  printf "$(printf '%s' "$1" | awk '{
    for (i = 1; i <= length($0); i += 2) {
      h = index("0123456789abcdef", substr($0, i, 1)) - 1
      l = index("0123456789abcdef", substr($0, i + 1, 1)) - 1
      printf "\\%03o", h * 16 + l
    }
  }')" > "$2"
}

# ed25519 (RFC 8032, section 5.1.7) in Perl with its core modules, for systems without OpenSSL 3
# (macOS's own openssl is LibreSSL, which has none). Arguments: public key hex, signature hex,
# file. Exits 0 only for a valid signature; refuses s >= L and points that don't decode.
# shellcheck disable=SC2016
ED25519_PL='
use strict; use warnings; use Math::BigInt; use Digest::SHA qw(sha512);
my ($pub_hex, $sig_hex, $file) = @ARGV;
my $p = Math::BigInt->new(2)->bpow(255)->bsub(19);
my $L = Math::BigInt->new(2)->bpow(252)->badd(Math::BigInt->new("27742317777372353535851937790883648493"));
sub m_ { my $x = $_[0]->copy->bmod($p); $x }
sub inv { $_[0]->copy->bmodpow($p->copy->bsub(2), $p) }
my $d = m_(Math::BigInt->new(-121665)->bmul(inv(Math::BigInt->new(121666))));
my $I = Math::BigInt->new(2)->bmodpow(scalar($p->copy->bsub(1)->bdiv(4)), $p);
sub from_le { my $h = unpack("H*", scalar reverse $_[0]); Math::BigInt->from_hex($h) }
sub decode {
  my $b = shift; return undef unless length($b) == 32;
  my $y = from_le($b); my $sign = $y->copy->brsft(255)->is_one ? 1 : 0;
  $y->band(Math::BigInt->new(2)->bpow(255)->bsub(1));
  return undef if $y->bcmp($p) >= 0;
  my $y2 = m_($y * $y);
  my $u = m_($y2 - 1); my $v = m_($d * $y2 + 1);
  my $v3 = m_($v * $v * $v);
  my $x = m_($u * $v3 * ($u * m_($v3 * $v3 * $v))->bmodpow(scalar($p->copy->bsub(5)->bdiv(8)), $p));
  my $vx2 = m_($v * $x * $x);
  if ($vx2->bcmp($u) != 0) {
    return undef unless $vx2->bcmp(m_(-$u)) == 0;
    $x = m_($x * $I);
  }
  return undef if $x->is_zero && $sign;
  $x = m_(-$x) if ($x->is_odd ? 1 : 0) != $sign;
  return [$x, $y, Math::BigInt->new(1), m_($x * $y)];
}
sub add {
  my ($P, $Q) = @_;
  my $A = m_(($P->[1] - $P->[0]) * ($Q->[1] - $Q->[0]));
  my $B = m_(($P->[1] + $P->[0]) * ($Q->[1] + $Q->[0]));
  my $C = m_($P->[3] * 2 * $d * $Q->[3]);
  my $D = m_($P->[2] * 2 * $Q->[2]);
  my ($E, $F, $G, $H) = ($B - $A, $D - $C, $D + $C, $B + $A);
  return [m_($E * $F), m_($G * $H), m_($F * $G), m_($E * $H)];
}
sub mul {
  my ($s, $P) = @_;
  my $Q = [Math::BigInt->new(0), Math::BigInt->new(1), Math::BigInt->new(1), Math::BigInt->new(0)];
  for my $bit (split //, substr($s->as_bin, 2)) { $Q = add($Q, $Q); $Q = add($Q, $P) if $bit }
  return $Q;
}
my $Bx = Math::BigInt->new("15112221349535400772501151409588531511454012693041857206046113283949847762202");
my $By = Math::BigInt->new("46316835694926478169428394003475163141307993866256225615783033603165251855960");
my $Bp = [$Bx, $By, Math::BigInt->new(1), m_($Bx * $By)];
exit 1 unless $pub_hex =~ /\A[0-9a-f]{64}\z/ && $sig_hex =~ /\A[0-9a-f]{128}\z/;
my $pub = pack("H*", $pub_hex); my $sig = pack("H*", $sig_hex);
open(my $fh, "<:raw", $file) or exit 1; local $/; my $msg = <$fh>; $msg = "" unless defined $msg; close $fh;
my $A = decode($pub) or exit 1;
my $R = decode(substr($sig, 0, 32)) or exit 1;
my $S = from_le(substr($sig, 32, 32));
exit 1 if $S->bcmp($L) >= 0;
my $k = from_le(sha512(substr($sig, 0, 32) . $pub . $msg))->bmod($L);
my $left = mul($S, $Bp);
my $right = add($R, mul($k, $A));
exit 1 unless m_($left->[0] * $right->[2])->bcmp(m_($right->[0] * $left->[2])) == 0
  && m_($left->[1] * $right->[2])->bcmp(m_($right->[1] * $left->[2])) == 0;
exit 0;
'

openssl3() {
  command -v openssl >/dev/null 2>&1 || return 1
  case "$(openssl version 2>/dev/null)" in "OpenSSL "[3-9]*) return 0 ;; *) return 1 ;; esac
}

# Whether $2 (hex) is the release key's signature of file $1.
signed_by_release() { # file sighex
  with=${RONDUN_VERIFY_WITH:-}
  if [ -z "$with" ]; then
    if openssl3; then with=openssl
    elif command -v perl >/dev/null 2>&1 && perl -MMath::BigInt -MDigest::SHA -e 1 2>/dev/null; then with=perl
    else die "needs OpenSSL 3 or Perl to check the release's signature; nothing was installed"
    fi
  fi
  case $with in
    openssl)
      # The key as a SubjectPublicKeyInfo: the ed25519 prefix, then its 32 bytes.
      unhex "302a300506032b6570032100$UPDATE_KEY" "$tmp/key.der"
      unhex "$2" "$tmp/sig.bin"
      openssl pkey -pubin -inform DER -in "$tmp/key.der" -out "$tmp/key.pem" 2>/dev/null &&
        openssl pkeyutl -verify -pubin -inkey "$tmp/key.pem" -rawin -in "$1" -sigfile "$tmp/sig.bin" >/dev/null 2>&1 ;;
    perl) perl -e "$ED25519_PL" "$UPDATE_KEY" "$2" "$1" ;;
    *) die "RONDUN_VERIFY_WITH is openssl or perl, not $with" ;;
  esac
}

valid_version() {
  case $1 in
    ''|*[!0-9.]*|.*|*.|*..*) return 1 ;;
  esac
  [ "$(printf '%s' "$1" | tr -cd . | wc -c | tr -d ' ')" = 2 ]
}

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t rondun)
# The temporary folder goes on every exit, success or not.
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

# 2. The version.
if [ -z "$version" ]; then
  fetch "$DOWNLOAD_BASE/download/latest" "$tmp/latest" ||
    die "no answer from $DOWNLOAD_BASE/download/latest; nothing was installed"
  version=$(tr -d ' \r\n' < "$tmp/latest")
fi
valid_version "$version" || die "\"$version\" isn't a version such as 1.2.3; nothing was installed"
folder="$DOWNLOAD_BASE/download/$version"

# 3. The signed list.
fetch "$folder/versions.json" "$tmp/versions.json" ||
  die "rondun $version has no list of files at $folder; nothing was installed"
fetch "$folder/versions.json.sig" "$tmp/versions.json.sig" ||
  die "rondun $version's list has no signature; nothing was installed"
sig=$(tr -d ' \r\n' < "$tmp/versions.json.sig")
case $sig in *[!0-9a-f]*|'') die "rondun $version's signature isn't hex; nothing was installed" ;; esac
signed_by_release "$tmp/versions.json" "$sig" ||
  die "rondun $version's list isn't signed with the release key; nothing was installed"

# One file of the list, as "<name> <size> <sha256>": the entry for this version, program and
# target. The list is serde's pretty JSON, one field a line; it is trusted once its signature is.
entry() { # program
  awk -v p="$1" -v t="$target" -v v="$version" '
    { line = $0; gsub(/^[ \t]+/, "", line); gsub(/[ \t,]+$/, "", line) }
    line ~ /^"[a-z0-9_]+": / {
      k = line; sub(/^"/, "", k); sub(/".*/, "", k)
      val = line; sub(/^"[a-z0-9_]+": /, "", val); gsub(/"/, "", val)
      f[k] = val
    }
    line ~ /^}/ {
      if (f["program"] == p && f["target"] == t && f["version"] == v) {
        n = split(f["url"], parts, "/")
        print parts[n], f["size"], f["sha256"]
        exit
      }
      split("", f)
    }' "$tmp/versions.json"
}

# 4. A file from the list, checked: its name, size and SHA-256 are the signed list's.
get() { # program -> sets got (the downloaded file) and got_name
  line=$(entry "$1")
  [ -n "$line" ] || return 1
  # Split on spaces on purpose: the fields hold none.
  # shellcheck disable=SC2086
  set -- $line
  got_name=$1 want_size=$2 want_sum=$3
  case $got_name in ''|*[!A-Za-z0-9._+-]*|.*) die "the list names an odd file, \"$got_name\"; nothing was installed" ;; esac
  case $want_size in ''|*[!0-9]*) die "the list gives $got_name no size; nothing was installed" ;; esac
  got="$tmp/$got_name"
  fetch "$folder/$got_name" "$got" || die "can't download $folder/$got_name; nothing was installed"
  [ "$(size_of "$got")" = "$want_size" ] ||
    die "$got_name is $(size_of "$got") bytes, not the $want_size the signed list gives; nothing was installed"
  [ "$(sha256_of "$got")" = "$want_sum" ] ||
    die "$got_name doesn't match the SHA-256 the signed list gives; nothing was installed"
}

get rondun || die "rondun $version has no build for $target yet; nothing was installed"
command_file=$got
app_file=""
if [ "$os" = apple-darwin ]; then
  if get rondun.app; then app_file=$got; else say "rondun $version has no desktop app for $target; installing the command only"; fi
fi

# 5. Into place. Everything is checked before anything moves.
chmod 755 "$command_file"
"$command_file" --version >/dev/null 2>&1 || die "the downloaded rondun doesn't run here; nothing was installed"
if [ -n "$app_file" ]; then
  mkdir "$tmp/app"
  tar -xzf "$app_file" -C "$tmp/app" || die "the desktop app's archive doesn't open; nothing was installed"
  [ -x "$tmp/app/rondun.app/Contents/MacOS/rondun-desktop" ] ||
    die "the desktop app's archive holds no rondun.app; nothing was installed"
fi

home="${RONDUN_HOME:-$HOME/.rondun}"
bin="$home/bin"
mkdir -p "$bin"
part="$bin/.rondun.part.$$"
cp "$command_file" "$part"
chmod 755 "$part"
mv -f "$part" "$bin/rondun"

# ~/.local/bin/rondun is a link to it, swapped in one rename.
local_bin="$HOME/.local/bin"
mkdir -p "$local_bin"
ln -s "$bin/rondun" "$local_bin/.rondun.link.$$"
mv -f "$local_bin/.rondun.link.$$" "$local_bin/rondun"

if [ -n "$app_file" ]; then
  apps="$HOME/Applications"
  mkdir -p "$apps"
  new="$apps/.rondun.app.new.$$" old="$apps/.rondun.app.old.$$"
  rm -rf "$new"
  mv "$tmp/app/rondun.app" "$new"
  if [ -e "$apps/rondun.app" ]; then
    mv "$apps/rondun.app" "$old"
    mv "$new" "$apps/rondun.app" || { mv "$old" "$apps/rondun.app"; die "couldn't put rondun.app in $apps; the old one stays"; }
    rm -rf "$old"
  else
    mv "$new" "$apps/rondun.app"
  fi
fi

say "installed rondun $version: $bin/rondun, linked from $local_bin/rondun"
[ -z "$app_file" ] || say "installed the desktop app: $HOME/Applications/rondun.app (if it was open, quit it and open it again)"
case ":${PATH:-}:" in
  *":$local_bin:"*) ;;
  *) say "$local_bin isn't on your PATH. Add it: export PATH=\"\$HOME/.local/bin:\$PATH\" (in ~/.zshrc, ~/.bashrc or your shell's file)" ;;
esac
say "next: run 'rondun connect' to connect your coding tools"
