#!/usr/bin/env sh
set -eu

REPO="jrsimog/whatsapp-mcp-rs"
BIN_NAME="whatsapp-mcp-rs"
INSTALL_DIR="${WA_MCP_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${WA_MCP_VERSION:-latest}"

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "error: required command '$1' not found" >&2
        exit 1
    }
}

need_cmd curl
need_cmd tar

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)
        case "$ARCH" in
            x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
            aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
            *) echo "error: unsupported Linux architecture '$ARCH'" >&2; exit 1 ;;
        esac
        ;;
    Darwin)
        case "$ARCH" in
            arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
            x86_64) TARGET="x86_64-apple-darwin" ;;
            *) echo "error: unsupported macOS architecture '$ARCH'" >&2; exit 1 ;;
        esac
        ;;
    *)
        echo "error: unsupported OS '$OS' (for Windows, download the .zip archive from GitHub Releases)" >&2
        exit 1
        ;;
esac

if [ "$VERSION" = "latest" ]; then
    EFFECTIVE_URL="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
    TAG="${EFFECTIVE_URL##*/}"
    if [ -z "$TAG" ] || [ "$TAG" = "latest" ] || [ "$TAG" = "releases" ]; then
        echo "error: could not resolve latest release tag for ${REPO}" >&2
        exit 1
    fi
else
    TAG="$VERSION"
fi

ASSET="${BIN_NAME}-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "Downloading ${ASSET}..."
curl -fsSL "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
curl -fsSL "${BASE_URL}/${ASSET}.sha256" -o "${TMP_DIR}/${ASSET}.sha256"

echo "Verifying SHA-256 checksum..."
(
    cd "$TMP_DIR"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum -c "${ASSET}.sha256"
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 -c "${ASSET}.sha256"
    else
        echo "error: neither sha256sum nor shasum found; refusing unverified binary" >&2
        exit 1
    fi
)

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
install -m 0755 "${TMP_DIR}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"

echo "Installed ${BIN_NAME} ${TAG} to ${INSTALL_DIR}/${BIN_NAME}"

add_path_to_rc() {
    rc_file="$1"
    line="$2"
    if [ -f "$rc_file" ]; then
        if grep -Fqs "$INSTALL_DIR" "$rc_file"; then
            return 0
        fi
        if [ "$INSTALL_DIR" = "$HOME/.local/bin" ] && grep -Fqs '$HOME/.local/bin' "$rc_file"; then
            return 0
        fi
    fi
    mkdir -p "$(dirname "$rc_file")"
    printf '\n# whatsapp-mcp-rs\n%s\n' "$line" >> "$rc_file"
    echo "Updated ${rc_file} with ${INSTALL_DIR} in PATH"
}

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        if [ "${WA_MCP_NO_MODIFY_PATH:-0}" = "1" ]; then
            echo "Note: add ${INSTALL_DIR} to your PATH:"
            echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        else
            USER_SHELL="$(basename "${SHELL:-sh}")"
            if [ "$INSTALL_DIR" = "$HOME/.local/bin" ]; then
                PORTABLE_DIR="\$HOME/.local/bin"
            else
                PORTABLE_DIR="${INSTALL_DIR}"
            fi
            EXPORT_LINE="export PATH=\"${PORTABLE_DIR}:\$PATH\""
            case "$USER_SHELL" in
                zsh)
                    add_path_to_rc "${ZDOTDIR:-$HOME}/.zshrc" "$EXPORT_LINE"
                    ;;
                bash)
                    add_path_to_rc "$HOME/.bashrc" "$EXPORT_LINE"
                    ;;
                fish)
                    add_path_to_rc "${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish" "fish_add_path \"${INSTALL_DIR}\""
                    ;;
                *)
                    add_path_to_rc "$HOME/.profile" "$EXPORT_LINE"
                    ;;
            esac
            echo "Restart your shell or run: ${EXPORT_LINE}"
        fi
        ;;
esac
