#!/usr/bin/env bash
set -euo pipefail

# Build a Debian/Ubuntu .deb package for whatsapp-mcp-rs using standard dpkg-deb.
# Usage:
#   ./packaging/deb/build-deb.sh <version> <deb_arch> <binary_path> [out_dir]
# Example:
#   ./packaging/deb/build-deb.sh 0.5.1 amd64 target/release/whatsapp-mcp-rs dist

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
    echo "usage: $0 <version> <deb_arch: amd64|arm64> <binary_path> [out_dir]" >&2
    exit 1
fi

RAW_VERSION="$1"
VERSION="${RAW_VERSION#v}"
DEB_ARCH="$2"
BINARY_PATH="$3"
OUT_DIR="${4:-dist}"

case "$VERSION" in
    [0-9]*) ;;
    *)
        echo "error: invalid Debian version '$VERSION' (must start with a digit, e.g. 0.5.1)" >&2
        exit 1
        ;;
esac

case "$DEB_ARCH" in
    amd64|arm64) ;;
    *)
        echo "error: unsupported deb arch '$DEB_ARCH' (expected amd64 or arm64)" >&2
        exit 1
        ;;
esac

if [ ! -f "$BINARY_PATH" ]; then
    echo "error: binary not found at '$BINARY_PATH'" >&2
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PKG_NAME="whatsapp-mcp-rs"
CLI_ALIAS="whatsapp-mcp"
OUT_FILE="${OUT_DIR}/${PKG_NAME}_${VERSION}_${DEB_ARCH}.deb"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

STAGE="${WORK_DIR}/${PKG_NAME}_${VERSION}_${DEB_ARCH}"
mkdir -p \
    "${STAGE}/DEBIAN" \
    "${STAGE}/usr/bin" \
    "${STAGE}/usr/lib/systemd/user" \
    "${STAGE}/usr/share/doc/${PKG_NAME}" \
    "${STAGE}/usr/share/bash-completion/completions" \
    "${STAGE}/usr/share/zsh/vendor-completions" \
    "${STAGE}/usr/share/fish/vendor_completions.d"

# 1. Core Rust binary
install -m 0755 "$BINARY_PATH" "${STAGE}/usr/bin/${PKG_NAME}"
if command -v strip >/dev/null 2>&1; then
    strip "${STAGE}/usr/bin/${PKG_NAME}" 2>/dev/null || true
fi

# 2. Global convenience launcher (/usr/bin/whatsapp-mcp) available in all shells
cat > "${STAGE}/usr/bin/${CLI_ALIAS}" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

readonly BIN="/usr/bin/whatsapp-mcp-rs"
readonly SERVICE="whatsapp-mcp-rs"
ENV_FILE="${WA_MCP_ENV_FILE:-$HOME/.config/whatsapp-mcp-rs/env}"

load_env_file() {
    local file="$1"
    local line key val
    while IFS= read -r line || [[ -n "$line" ]]; do
        line="${line%$'\r'}"
        [[ -z "$line" || "$line" =~ ^[[:space:]]*# ]] && continue
        [[ "$line" == export\ * ]] && line="${line#export }"
        [[ "$line" == *=* ]] || continue
        key="${line%%=*}"
        val="${line#*=}"
        key="${key#"${key%%[![:space:]]*}"}"
        key="${key%"${key##*[![:space:]]}"}"
        [[ "$key" =~ ^(WA_[A-Z0-9_]+|MCP_[A-Z0-9_]+|RUST_LOG)$ ]] || continue
        if [[ ${#val} -ge 2 && ( ( "$val" == \"*\" && "$val" == *\" ) || ( "$val" == \'*\' && "$val" == *\' ) ) ]]; then
            val="${val:1:${#val}-2}"
        fi
        printf -v "$key" '%s' "$val"
        export "${key?}"
    done < "$file"
}

if [[ -f "$ENV_FILE" ]]; then
    load_env_file "$ENV_FILE"
fi

STORE_DIR="${WA_MCP_STORE_DIR:-$HOME/.config/whatsapp-mcp-rs/store}"
DEVICE_PLATFORM="${WA_DEVICE_PLATFORM:-desktop}"

URL_ARGS=()
if [[ -n "${WA_MCP_API_URL:-}" ]]; then
    URL_ARGS+=(--api-url "$WA_MCP_API_URL")
fi

BIND_ARGS=()
if [[ -n "${WA_MCP_API_BIND:-}" ]]; then
    BIND_ARGS+=(--api-bind "$WA_MCP_API_BIND")
fi

DEVICE_ARGS=(--device-platform "$DEVICE_PLATFORM")
if [[ -n "${WA_DEVICE_NAME:-}" ]]; then
    DEVICE_ARGS+=(--device-name "$WA_DEVICE_NAME")
fi
if [[ -n "${WA_DEVICE_TAG:-}" ]]; then
    DEVICE_ARGS+=(--device-tag "$WA_DEVICE_TAG")
fi
if [[ -n "${WA_BROWSER:-}" ]]; then
    DEVICE_ARGS+=(--browser "$WA_BROWSER")
fi
if [[ -n "${WA_BROWSER_BIN:-}" ]]; then
    DEVICE_ARGS+=(--browser-bin "$WA_BROWSER_BIN")
fi

ensure_store_dir() {
    mkdir -p "$STORE_DIR"
    chmod 700 "$STORE_DIR" 2>/dev/null || true
}

stop_service_if_running() {
    if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet "$SERVICE" 2>/dev/null; then
        systemctl --user stop "$SERVICE"
    fi
}

usage() {
    cat <<'USAGE'
Usage: whatsapp-mcp <command> [args]

Commands:
  qr | login | run       Start interactive daemon and open QR pairing popup (default)
  pair <phone>           Link device using an 8-character numeric pairing code
  on | start             Enable and start the background systemd --user service
  off | stop             Stop and disable the background systemd --user service
  restart                Restart the background systemd --user service
  status                 Show systemd service status and live /api/health
  logs [journalctl args] Show recent daemon logs (e.g. `whatsapp-mcp logs -f`)
  health                 Query /api/health JSON from the running daemon
  presence <target>      Check an individual contact online status or last seen
  stats [--json]         Show RAM/CPU/disk usage and MCP tool latencies/tokens
  doctor                 Run local security, SQLite, LID, and connectivity self-check
  browsers               Detect installed desktop browsers on this machine
  set-lock-code          Configure local PBKDF2 secret code for restricted chats
  unlock [args]          Unlock restricted chats via hidden terminal prompt
  lock                   Immediately re-lock restricted chats
  vault <export|merge>   Export or merge SHA-256 / AES-256-GCM portable .wmv vaults
  mcp [args]             Run stdio MCP server against the configured store
  daemon [args]          Run raw `whatsapp-mcp-rs daemon` with custom arguments
  version                Print binary version
  help                   Show this help message

Optional environment overrides (~/.config/whatsapp-mcp-rs/env):
  WA_MCP_STORE_DIR, WA_MCP_API_BIND, WA_MCP_API_URL, WA_DEVICE_NAME,
  WA_DEVICE_TAG, WA_DEVICE_PLATFORM, WA_BROWSER, WA_BROWSER_BIN
USAGE
}

cmd="${1:-qr}"
shift || true

case "$cmd" in
    qr|login|run)
        ensure_store_dir
        stop_service_if_running
        exec "$BIN" daemon \
            --store-dir "$STORE_DIR" \
            "${BIND_ARGS[@]}" \
            "${DEVICE_ARGS[@]}" \
            "$@"
        ;;
    pair)
        phone="${1:-}"
        if [[ -z "$phone" ]]; then
            echo "usage: whatsapp-mcp pair <phone_with_country_code>" >&2
            exit 1
        fi
        shift || true
        ensure_store_dir
        stop_service_if_running
        exec "$BIN" daemon \
            --store-dir "$STORE_DIR" \
            "${BIND_ARGS[@]}" \
            "${DEVICE_ARGS[@]}" \
            --pair-phone "$phone" \
            "$@"
        ;;
    on|start)
        ensure_store_dir
        systemctl --user daemon-reload
        systemctl --user enable --now "$SERVICE"
        systemctl --user --no-pager status "$SERVICE"
        ;;
    off|stop)
        systemctl --user disable --now "$SERVICE"
        echo "${SERVICE} stopped and disabled."
        ;;
    restart)
        systemctl --user daemon-reload
        systemctl --user restart "$SERVICE"
        systemctl --user --no-pager status "$SERVICE"
        ;;
    status)
        systemctl --user --no-pager status "$SERVICE" || true
        echo "--- health ---"
        "$BIN" health --store-dir "$STORE_DIR" "${URL_ARGS[@]}" || true
        ;;
    logs)
        exec journalctl --user -u "$SERVICE" -n 50 --no-pager "$@"
        ;;
    health)
        exec "$BIN" health --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    presence)
        exec "$BIN" presence --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    stats)
        exec "$BIN" stats --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    doctor)
        exec "$BIN" doctor --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    browsers)
        exec "$BIN" browsers "$@"
        ;;
    set-lock-code)
        ensure_store_dir
        exec "$BIN" set-lock-code --store-dir "$STORE_DIR" "$@"
        ;;
    unlock)
        exec "$BIN" unlock --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    lock)
        exec "$BIN" lock --store-dir "$STORE_DIR" "${URL_ARGS[@]}" "$@"
        ;;
    vault)
        ensure_store_dir
        exec "$BIN" vault "$@"
        ;;
    mcp)
        exec "$BIN" mcp --store-dir "$STORE_DIR" "$@"
        ;;
    daemon)
        exec "$BIN" daemon "$@"
        ;;
    version|--version|-V)
        exec "$BIN" --version
        ;;
    help|--help|-h)
        usage
        ;;
    *)
        echo "error: unknown command '$cmd'" >&2
        echo "" >&2
        usage >&2
        exit 1
        ;;
esac
EOF
chmod 0755 "${STAGE}/usr/bin/${CLI_ALIAS}"

# 3. Shell completions for bash, zsh, and fish (standard Debian vendor directories)
cat > "${STAGE}/usr/share/bash-completion/completions/${PKG_NAME}" <<'EOF'
_whatsapp_mcp_rs() {
    local cur prev words cword
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    if [[ ${COMP_CWORD} -eq 1 ]]; then
        COMPREPLY=( $(compgen -W "daemon mcp health presence stats browsers set-lock-code unlock lock doctor vault help --help --version" -- "${cur}") )
        return 0
    fi
    case "${COMP_WORDS[1]}" in
        daemon)
            if [[ "${prev}" == "--qr-mode" ]]; then
                COMPREPLY=( $(compgen -W "auto web terminal none" -- "${cur}") )
                return 0
            fi
            COMPREPLY=( $(compgen -W "--store-dir --api-bind --strict-port --allow-remote --allowed-hosts --api-token --read-only-api-token --wa-version --pair-phone --device-name --device-tag --device-platform --qr-mode --browser --browser-bin --read-only --allow-recipients --allow-chats --send-dirs --max-media-mb --media-retention-days --confirm-send --no-scrub --untrusted-fence --max-sends-per-minute --max-sends-per-day --kill-switch --send-jitter-ms --dedup-window-secs --auto-reject-calls --online-presence --auto-relink-on-logout --no-auto-relink --toolsets --enable-http-mcp --webhook-url --webhook-secret --webhook-events --webhook-include-content --help" -- "${cur}") )
            ;;
        mcp)
            COMPREPLY=( $(compgen -W "--store-dir --api-url --api-token --read-only --allow-recipients --allow-chats --send-dirs --max-media-mb --confirm-send --no-scrub --untrusted-fence --max-sends-per-minute --max-sends-per-day --kill-switch --send-jitter-ms --dedup-window-secs --toolsets --help" -- "${cur}") )
            ;;
        vault)
            if [[ ${COMP_CWORD} -eq 2 ]]; then
                COMPREPLY=( $(compgen -W "export merge --help" -- "${cur}") )
            elif [[ "${COMP_WORDS[2]}" == "export" ]]; then
                COMPREPLY=( $(compgen -W "--store-dir --output --passphrase --encrypt --help" -- "${cur}") )
            elif [[ "${COMP_WORDS[2]}" == "merge" ]]; then
                COMPREPLY=( $(compgen -W "--store-dir --input --passphrase --help" -- "${cur}") )
            fi
            ;;
        health|doctor|lock)
            COMPREPLY=( $(compgen -W "--store-dir --api-url --api-token --help" -- "${cur}") )
            ;;
        presence)
            COMPREPLY=( $(compgen -W "--wait-seconds --store-dir --api-url --api-token --help" -- "${cur}") )
            ;;
        stats)
            COMPREPLY=( $(compgen -W "--store-dir --api-url --api-token --window-hours --json --help" -- "${cur}") )
            ;;
        unlock)
            COMPREPLY=( $(compgen -W "--store-dir --api-url --api-token --ttl-seconds --help" -- "${cur}") )
            ;;
        set-lock-code)
            COMPREPLY=( $(compgen -W "--store-dir --help" -- "${cur}") )
            ;;
        browsers)
            COMPREPLY=( $(compgen -W "--help" -- "${cur}") )
            ;;
    esac
}
complete -F _whatsapp_mcp_rs whatsapp-mcp-rs
EOF
chmod 0644 "${STAGE}/usr/share/bash-completion/completions/${PKG_NAME}"

cat > "${STAGE}/usr/share/bash-completion/completions/${CLI_ALIAS}" <<'EOF'
_whatsapp_mcp() {
    local cur
    cur="${COMP_WORDS[COMP_CWORD]}"
    if [[ ${COMP_CWORD} -eq 1 ]]; then
        COMPREPLY=( $(compgen -W "qr login run pair on start off stop restart status logs health presence stats doctor browsers set-lock-code unlock lock vault mcp daemon version help" -- "${cur}") )
    fi
}
complete -F _whatsapp_mcp whatsapp-mcp
EOF
chmod 0644 "${STAGE}/usr/share/bash-completion/completions/${CLI_ALIAS}"

cat > "${STAGE}/usr/share/zsh/vendor-completions/_${PKG_NAME}" <<'EOF'
#compdef whatsapp-mcp-rs

_whatsapp_mcp_rs() {
    local -a commands
    commands=(
        'daemon:Run the persistent WhatsApp daemon and HTTP control API'
        'mcp:Run the MCP server over stdio'
        'health:Query /api/health JSON from the running daemon'
        'presence:Check an individual contact online presence or last seen'
        'stats:Show RAM/CPU/disk consumption and MCP tool telemetry'
        'browsers:Detect installed desktop browsers'
        'set-lock-code:Configure local PBKDF2 secret code for restricted chats'
        'unlock:Unlock restricted chats via hidden terminal prompt'
        'lock:Immediately re-lock restricted chats'
        'doctor:Run local security, SQLite, LID, and connectivity self-check'
        'vault:Export or merge portable SHA-256 / AES-256-GCM .wmv vaults'
        'help:Print help information'
    )
    _arguments -C \
        '(-h --help)'{-h,--help}'[Print help]' \
        '(-V --version)'{-V,--version}'[Print version]' \
        '1:command:->cmds' \
        '*::arg:->args'
    case $state in
        cmds)
            _describe 'command' commands
            ;;
    esac
}

_whatsapp_mcp_rs "$@"
EOF
chmod 0644 "${STAGE}/usr/share/zsh/vendor-completions/_${PKG_NAME}"

cat > "${STAGE}/usr/share/zsh/vendor-completions/_${CLI_ALIAS}" <<'EOF'
#compdef whatsapp-mcp

_whatsapp_mcp() {
    local -a commands
    commands=(
        'qr:Start interactive daemon with browser QR popup'
        'login:Alias for qr'
        'run:Alias for qr'
        'pair:Link device with 8-character numeric pairing code'
        'on:Enable and start systemd --user daemon'
        'start:Alias for on'
        'off:Stop and disable systemd --user daemon'
        'stop:Alias for off'
        'restart:Restart systemd --user daemon'
        'status:Show systemd status and live /api/health'
        'logs:Show recent systemd journal logs'
        'health:Query /api/health JSON'
        'presence:Check an individual contact online presence or last seen'
        'stats:Show resource and MCP tool usage stats'
        'doctor:Run security and SQLite self-check'
        'browsers:List detected desktop browsers'
        'set-lock-code:Configure local PBKDF2 secret code'
        'unlock:Unlock restricted chats from terminal'
        'lock:Re-lock restricted chats immediately'
        'vault:Export or merge portable SHA-256 / AES-256-GCM .wmv vaults'
        'mcp:Run MCP stdio server'
        'daemon:Run raw whatsapp-mcp-rs daemon'
        'version:Print binary version'
        'help:Show help message'
    )
    _describe 'command' commands
}

_whatsapp_mcp "$@"
EOF
chmod 0644 "${STAGE}/usr/share/zsh/vendor-completions/_${CLI_ALIAS}"

cat > "${STAGE}/usr/share/fish/vendor_completions.d/${PKG_NAME}.fish" <<'EOF'
complete -c whatsapp-mcp-rs -f
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "daemon" -d "Run persistent WhatsApp daemon and HTTP API"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "mcp" -d "Run MCP server over stdio"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "health" -d "Query /api/health JSON"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "presence" -d "Check an individual contact online presence or last seen"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "stats" -d "Show resource and tool usage stats"
complete -c whatsapp-mcp-rs -n "__fish_seen_subcommand_from daemon" -l qr-mode -r -f -a "auto web terminal none" -d "QR code display mode"
complete -c whatsapp-mcp-rs -n "__fish_seen_subcommand_from daemon" -l auto-relink-on-logout -d "Auto-relink once on LoggedOut"
complete -c whatsapp-mcp-rs -n "__fish_seen_subcommand_from daemon" -l no-auto-relink -d "Disable automatic relink on LoggedOut"
complete -c whatsapp-mcp-rs -n "__fish_seen_subcommand_from presence" -l wait-seconds -r -d "Active probe wait timeout (1-5s)"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "browsers" -d "Detect installed desktop browsers"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "set-lock-code" -d "Configure local PBKDF2 secret code"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "unlock" -d "Unlock restricted chats from terminal"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "lock" -d "Immediately re-lock restricted chats"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "doctor" -d "Run security and SQLite self-check"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "vault" -d "Export or merge portable .wmv vaults"
complete -c whatsapp-mcp-rs -n "__fish_use_subcommand" -a "help" -d "Print help"
EOF
chmod 0644 "${STAGE}/usr/share/fish/vendor_completions.d/${PKG_NAME}.fish"

cat > "${STAGE}/usr/share/fish/vendor_completions.d/${CLI_ALIAS}.fish" <<'EOF'
complete -c whatsapp-mcp -f
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "qr login run" -d "Start daemon with browser QR popup"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "pair" -d "Pair with 8-character numeric code"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "on start" -d "Enable and start systemd --user service"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "off stop" -d "Stop and disable systemd --user service"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "restart" -d "Restart systemd --user service"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "status" -d "Show service status and health"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "logs" -d "Show daemon logs"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "health" -d "Query /api/health JSON"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "presence" -d "Check an individual contact online presence or last seen"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "stats" -d "Show resource and tool usage stats"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "doctor" -d "Run security and SQLite self-check"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "browsers" -d "Detect installed desktop browsers"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "set-lock-code" -d "Configure local PBKDF2 secret code"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "unlock" -d "Unlock restricted chats"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "lock" -d "Re-lock restricted chats"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "vault" -d "Export or merge portable .wmv vaults"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "mcp" -d "Run MCP stdio server"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "daemon" -d "Run raw daemon"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "version" -d "Print version"
complete -c whatsapp-mcp -n "__fish_use_subcommand" -a "help" -d "Show help"
EOF
chmod 0644 "${STAGE}/usr/share/fish/vendor_completions.d/${CLI_ALIAS}.fish"

# 4. Documentation
install -m 0644 "${REPO_ROOT}/README.md" "${STAGE}/usr/share/doc/${PKG_NAME}/README.md"
install -m 0644 "${REPO_ROOT}/CHANGELOG.md" "${STAGE}/usr/share/doc/${PKG_NAME}/CHANGELOG.md"
if [ -f "${REPO_ROOT}/LICENSE" ]; then
    install -m 0644 "${REPO_ROOT}/LICENSE" "${STAGE}/usr/share/doc/${PKG_NAME}/copyright"
fi

# 5. systemd --user service unit
cat > "${STAGE}/usr/lib/systemd/user/${PKG_NAME}.service" <<'EOF'
[Unit]
Description=whatsapp-mcp-rs local WhatsApp daemon and MCP HTTP server
After=network-online.target graphical-session.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=-%h/.config/whatsapp-mcp-rs/env
ExecStart=/usr/bin/whatsapp-mcp-rs daemon --store-dir %h/.config/whatsapp-mcp-rs/store --qr-mode auto
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF
chmod 0644 "${STAGE}/usr/lib/systemd/user/${PKG_NAME}.service"

# 6. Debian maintainer scripts (Policy-compliant: global /usr/bin + vendor completions, never mutate user dotfiles)
cat > "${STAGE}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e

if [ "$1" = "configure" ]; then
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ] && command -v systemctl >/dev/null 2>&1; then
        USER_UID="$(id -u "$SUDO_USER" 2>/dev/null || true)"
        if [ -n "$USER_UID" ] && [ -S "/run/user/${USER_UID}/bus" ]; then
            su -s /bin/sh "$SUDO_USER" -c "XDG_RUNTIME_DIR=/run/user/${USER_UID} systemctl --user daemon-reload" >/dev/null 2>&1 || true
        fi
    fi

    echo "whatsapp-mcp-rs installed globally in /usr/bin (commands: whatsapp-mcp, whatsapp-mcp-rs)."
    echo "Shell completions installed for bash, zsh, and fish."
    echo "Quick start:"
    echo "  whatsapp-mcp qr      # Link WhatsApp via compact browser QR popup"
    echo "  whatsapp-mcp on      # Enable and start background systemd --user service"
    echo "  whatsapp-mcp doctor  # Verify security, SQLite, and live health"
fi

exit 0
EOF
chmod 0755 "${STAGE}/DEBIAN/postinst"

cat > "${STAGE}/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e

if [ "$1" = "remove" ] || [ "$1" = "deconfigure" ]; then
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ] && command -v systemctl >/dev/null 2>&1; then
        USER_UID="$(id -u "$SUDO_USER" 2>/dev/null || true)"
        if [ -n "$USER_UID" ] && [ -S "/run/user/${USER_UID}/bus" ]; then
            su -s /bin/sh "$SUDO_USER" -c "XDG_RUNTIME_DIR=/run/user/${USER_UID} systemctl --user stop whatsapp-mcp-rs.service" >/dev/null 2>&1 || true
        fi
    fi
fi

exit 0
EOF
chmod 0755 "${STAGE}/DEBIAN/prerm"

INSTALLED_SIZE="$(du -sk "${STAGE}/usr" | awk '{print $1}')"

cat > "${STAGE}/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: net
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: José Simó <https://github.com/jrsimog/whatsapp-mcp-rs>
Homepage: https://github.com/jrsimog/whatsapp-mcp-rs
Depends: libc6 (>= 2.35), libgcc-s1, ca-certificates
Recommends: xdg-utils
Suggests: ffmpeg
Description: Native Rust WhatsApp daemon and Model Context Protocol (MCP) server
 Single-binary WhatsApp multi-device daemon and MCP server with 88 bilingual
 tools, SQLite WAL plus FTS5 full-text search, LID contact resolution, 14
 defense-in-depth security controls, AES-256-GCM encrypted vaults, invisible
 PBKDF2-protected locked chats, and live telemetry. Includes global
 whatsapp-mcp and whatsapp-mcp-rs commands, systemd user unit, and native bash,
 zsh, and fish completions.
EOF
chmod 0644 "${STAGE}/DEBIAN/control"

find "$STAGE" -type d -exec chmod 0755 {} +
bash -n "${STAGE}/usr/bin/${CLI_ALIAS}"
sh -n "${STAGE}/DEBIAN/postinst"
sh -n "${STAGE}/DEBIAN/prerm"

mkdir -p "$OUT_DIR"
dpkg-deb --root-owner-group --build "$STAGE" "$OUT_FILE"

(
    cd "$OUT_DIR"
    BASE_DEB="$(basename "$OUT_FILE")"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$BASE_DEB" > "${BASE_DEB}.sha256"
    else
        shasum -a 256 "$BASE_DEB" > "${BASE_DEB}.sha256"
    fi
    if command -v md5sum >/dev/null 2>&1; then
        md5sum "$BASE_DEB" > "${BASE_DEB}.md5"
    elif command -v md5 >/dev/null 2>&1; then
        printf '%s  %s\n' "$(md5 -q "$BASE_DEB")" "$BASE_DEB" > "${BASE_DEB}.md5"
    fi
)

echo "Built ${OUT_FILE}"
