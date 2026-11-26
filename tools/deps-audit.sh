#!/usr/bin/env bash
# Checks Singularr's dependencies with cargo-deny under deny.toml: security advisories,
# licenses, version requirements and sources.
#
#   bash tools/deps-audit.sh              every check
#   bash tools/deps-audit.sh advisories   one check: advisories, licenses, bans or sources
#
# Needs cargo, and curl or wget unless cargo-deny of the version below is installed. That
# release is downloaded into DEPS_AUDIT_HOME (default: a temporary folder) and verified by its
# checksum before it runs. Linux on x86_64 and arm64.
set -euo pipefail

VERSION=0.22.1
SUM_X86_64=13f7e825e9cb811c2f8de63f29b0f45851dfb53004029f0f2501af524728364d
SUM_AARCH64=0bac0838a1653ce693e4602b8634d15ca179edd2198e438af9c35ab1c551d509

cd "$(dirname "$0")/.."

if command -v cargo-deny >/dev/null 2>&1 && [ "$(cargo-deny --version 2>/dev/null)" = "cargo-deny $VERSION" ]; then
  DENY=cargo-deny
else
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) arch=x86_64; sum=$SUM_X86_64 ;;
    Linux-aarch64 | Linux-arm64) arch=aarch64; sum=$SUM_AARCH64 ;;
    *)
      echo "deps-audit: no cargo-deny download for $(uname -s) $(uname -m). Install cargo-deny $VERSION."
      exit 2
      ;;
  esac
  home="${DEPS_AUDIT_HOME:-}"
  if [ -z "$home" ]; then
    home="$(mktemp -d)"
    trap 'rm -rf "$home"' EXIT
  fi
  mkdir -p "$home"
  name="cargo-deny-$VERSION-$arch-unknown-linux-musl"
  DENY="$home/$name/cargo-deny"
  if [ ! -x "$DENY" ]; then
    url="https://github.com/EmbarkStudios/cargo-deny/releases/download/$VERSION/$name.tar.gz"
    if command -v curl >/dev/null 2>&1; then
      curl -fsSL --retry 5 --retry-delay 10 -o "$home/$name.tar.gz" "$url"
    else
      wget -q -O "$home/$name.tar.gz" "$url"
    fi
    echo "$sum  $home/$name.tar.gz" | sha256sum -c - >/dev/null \
      || { echo "deps-audit: the cargo-deny download does not match its checksum"; exit 2; }
    tar -xzf "$home/$name.tar.gz" -C "$home"
    rm -f "$home/$name.tar.gz"
  fi
fi

"$DENY" --version
if [ "$#" -eq 0 ]; then
  set -- advisories licenses bans sources
fi
exec "$DENY" --locked check "$@"
