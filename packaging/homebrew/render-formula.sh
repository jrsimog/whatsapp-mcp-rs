#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <version-without-v> <sha256sums-file>" >&2
  exit 2
fi

VERSION="${1#v}"
SUMS_FILE="$2"

if [[ ! "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Invalid SemVer version: ${VERSION}" >&2
  exit 2
fi

if [ ! -f "${SUMS_FILE}" ]; then
  echo "SHA256SUMS.txt file not found: ${SUMS_FILE}" >&2
  exit 2
fi

lookup_sum() {
  local archive="$1"
  local hash
  hash="$(awk -v file="${archive}" '$2 == file || $2 == "*" file { print $1; exit }' "${SUMS_FILE}")"
  if [ -z "${hash}" ]; then
    echo "Missing checksum for ${archive} in ${SUMS_FILE}" >&2
    exit 2
  fi
  if [[ ! "${hash}" =~ ^[0-9a-f]{64}$ ]]; then
    echo "Invalid SHA-256 checksum for ${archive}: ${hash}" >&2
    exit 2
  fi
  printf '%s' "${hash}"
}

SHA_DARWIN_ARM64="$(lookup_sum "whatsapp-mcp-rs-v${VERSION}-aarch64-apple-darwin.tar.gz")"
SHA_DARWIN_X64="$(lookup_sum "whatsapp-mcp-rs-v${VERSION}-x86_64-apple-darwin.tar.gz")"
SHA_LINUX_ARM64="$(lookup_sum "whatsapp-mcp-rs-v${VERSION}-aarch64-unknown-linux-gnu.tar.gz")"
SHA_LINUX_X64="$(lookup_sum "whatsapp-mcp-rs-v${VERSION}-x86_64-unknown-linux-gnu.tar.gz")"

cat <<EOF
class WhatsappMcpRs < Formula
  desc "High-performance native Rust WhatsApp daemon and MCP server"
  homepage "https://jrsimog.github.io/whatsapp-mcp-rs/"
  version "${VERSION}"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v#{version}/whatsapp-mcp-rs-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "${SHA_DARWIN_ARM64}"
    else
      url "https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v#{version}/whatsapp-mcp-rs-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "${SHA_DARWIN_X64}"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v#{version}/whatsapp-mcp-rs-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "${SHA_LINUX_ARM64}"
    else
      url "https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v#{version}/whatsapp-mcp-rs-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "${SHA_LINUX_X64}"
    end
  end

  def install
    bin.install "whatsapp-mcp-rs"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/whatsapp-mcp-rs --version")
  end
end
EOF
