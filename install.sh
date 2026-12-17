#!/usr/bin/env bash
# Install or update pandora from GitHub releases.
#
#   curl -fsSL https://raw.githubusercontent.com/jaimerson/pandora/main/install.sh | bash
#
# Environment:
#   PANDORA_VERSION      release tag to install, e.g. v0.1.12 (default: latest)
#   PANDORA_INSTALL_DIR  where the binary goes (default: ~/.local/bin)
#   PANDORA_DOWNLOAD_URL base URL serving the release assets (for mirrors/testing)
set -euo pipefail

repo="jaimerson/pandora"
install_dir="${PANDORA_INSTALL_DIR:-$HOME/.local/bin}"
version="${PANDORA_VERSION:-latest}"

say() { printf '\033[1mpandora\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

need() { command -v "$1" >/dev/null 2>&1 || fail "'$1' is required"; }
need curl
need tar
need uname

case "$(uname -s)" in
  Linux) platform="unknown-linux-musl" ;;
  Darwin) fail "no prebuilt macOS binaries; build from source instead:
  https://github.com/${repo}#macos" ;;
  *) fail "unsupported OS: $(uname -s) (Linux and WSL are supported; macOS builds from source)" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) fail "unsupported CPU: $(uname -m)" ;;
esac
target="${arch}-${platform}"
asset="pandora-${target}.tar.gz"

if [ -n "${PANDORA_DOWNLOAD_URL:-}" ]; then
  base="${PANDORA_DOWNLOAD_URL%/}"
elif [ "$version" = "latest" ]; then
  base="https://github.com/${repo}/releases/latest/download"
else
  base="https://github.com/${repo}/releases/download/${version}"
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

say "downloading ${asset} (${version})"
curl -fsSL "${base}/${asset}" -o "${tmp}/${asset}" || fail "download failed: ${base}/${asset}"
curl -fsSL "${base}/${asset}.sha256" -o "${tmp}/${asset}.sha256" || fail "checksum download failed"

expected="$(awk '{print $1}' "${tmp}/${asset}.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "${tmp}/${asset}" | awk '{print $1}')"
else
  actual="$(shasum -a 256 "${tmp}/${asset}" | awk '{print $1}')"
fi
[ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "checksum mismatch for ${asset}"

tar -xzf "${tmp}/${asset}" -C "$tmp"
[ -f "${tmp}/pandora" ] || fail "archive did not contain the pandora binary"

previous=""
if [ -x "${install_dir}/pandora" ]; then
  previous="$("${install_dir}/pandora" --version 2>/dev/null | awk '{print $2}' || true)"
fi

mkdir -p "$install_dir"
# Write next to the target then rename, so a running pandora is never half-overwritten.
cp "${tmp}/pandora" "${install_dir}/.pandora.new"
chmod 755 "${install_dir}/.pandora.new"
mv -f "${install_dir}/.pandora.new" "${install_dir}/pandora"

current="$("${install_dir}/pandora" --version | awk '{print $2}')"
if [ -n "$previous" ] && [ "$previous" != "$current" ]; then
  say "updated ${previous} → ${current} in ${install_dir}"
elif [ -n "$previous" ]; then
  say "already up to date (${current}) in ${install_dir}"
else
  say "installed ${current} to ${install_dir}"
fi

case ":${PATH}:" in
  *":${install_dir}:"*) ;;
  *) say "note: ${install_dir} is not on your PATH; add it to your shell profile:"
     printf '  export PATH="%s:$PATH"\n' "$install_dir" ;;
esac

if [ -z "$previous" ]; then
  say "next: run 'pandora setup' to install dependencies and configure your Claude token"
fi
