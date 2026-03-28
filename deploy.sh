#!/usr/bin/env bash
set -euo pipefail

# ═══════════════════════════════════════════════════════════
#  rust-proxy one-click deploy
#  Supports: Linux (systemd), macOS (launchd), Docker
#  Usage: ./deploy.sh [--bot-path /path/to/bot]
# ═══════════════════════════════════════════════════════════

PROXY_USER="proxyuser"
BOT_USER="botuser"
INSTALL_DIR="/opt/rust-proxy"
PROXY_PORT=8888
BOT_PATH=""

# Parse args
while [[ $# -gt 0 ]]; do
    case $1 in
        --bot-path) BOT_PATH="$2"; shift 2 ;;
        *) echo "Unknown arg: $1"; exit 1 ;;
    esac
done

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

info()  { echo -e "${GREEN}[✓]${NC} $1"; }
warn()  { echo -e "${YELLOW}[!]${NC} $1"; }
error() { echo -e "${RED}[✗]${NC} $1"; exit 1; }

# ─── Detect platform ───
detect_platform() {
    case "$(uname -s)" in
        Linux*)  PLATFORM="linux" ;;
        Darwin*) PLATFORM="macos" ;;
        *)       error "Unsupported platform: $(uname -s)" ;;
    esac
    info "Platform: $PLATFORM"
}

# ─── Build ───
build() {
    info "Building rust-proxy (release)..."
    SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
    cd "$SCRIPT_DIR"

    if ! command -v cargo &>/dev/null; then
        error "cargo not found. Install Rust: https://rustup.rs"
    fi

    cargo build --release --quiet
    info "Build complete: target/release/rust-proxy"
}

# ─── Install binary + config ───
install_files() {
    SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

    if [[ "$PLATFORM" == "linux" ]]; then
        sudo mkdir -p "$INSTALL_DIR"
        sudo cp "$SCRIPT_DIR/target/release/rust-proxy" "$INSTALL_DIR/"
        sudo cp "$SCRIPT_DIR/config.toml" "$INSTALL_DIR/"
        sudo chmod 755 "$INSTALL_DIR/rust-proxy"
        info "Installed to $INSTALL_DIR"
    else
        # macOS: install to /usr/local
        INSTALL_DIR="/usr/local/rust-proxy"
        sudo mkdir -p "$INSTALL_DIR"
        sudo cp "$SCRIPT_DIR/target/release/rust-proxy" "$INSTALL_DIR/"
        sudo cp "$SCRIPT_DIR/config.toml" "$INSTALL_DIR/"
        sudo chmod 755 "$INSTALL_DIR/rust-proxy"
        info "Installed to $INSTALL_DIR"
    fi
}

# ─── Create users ───
create_users() {
    if [[ "$PLATFORM" == "linux" ]]; then
        # Bot user (restricted)
        if ! id "$BOT_USER" &>/dev/null; then
            sudo useradd -r -s /bin/false "$BOT_USER"
            info "Created user: $BOT_USER"
        else
            warn "User $BOT_USER already exists"
        fi
    elif [[ "$PLATFORM" == "macos" ]]; then
        # macOS doesn't need a separate user for pf rules
        # We use sandbox-exec instead
        info "macOS: using sandbox-exec (no user creation needed)"
    fi
}

# ─── Firewall rules ───
setup_firewall() {
    if [[ "$PLATFORM" == "linux" ]]; then
        info "Setting up iptables rules for $BOT_USER..."

        # Remove old rules if they exist
        sudo iptables -D OUTPUT -m owner --uid-owner "$BOT_USER" -d 127.0.0.0/8 -j ACCEPT 2>/dev/null || true
        sudo iptables -D OUTPUT -m owner --uid-owner "$BOT_USER" -j DROP 2>/dev/null || true

        # Add rules: bot can only connect to localhost
        sudo iptables -A OUTPUT -m owner --uid-owner "$BOT_USER" -d 127.0.0.0/8 -j ACCEPT
        sudo iptables -A OUTPUT -m owner --uid-owner "$BOT_USER" -j DROP

        info "iptables: $BOT_USER restricted to localhost only"

        # Persist rules
        if command -v iptables-save &>/dev/null; then
            sudo iptables-save | sudo tee /etc/iptables/rules.v4 >/dev/null 2>&1 || true
            info "iptables rules persisted"
        fi

    elif [[ "$PLATFORM" == "macos" ]]; then
        info "macOS: firewall handled by sandbox-exec wrapper (see run-bot.sh)"
    fi
}

# ─── Systemd service (Linux) ───
setup_systemd() {
    [[ "$PLATFORM" != "linux" ]] && return

    cat <<UNIT | sudo tee /etc/systemd/system/rust-proxy.service >/dev/null
[Unit]
Description=rust-proxy network sandbox
After=network.target

[Service]
Type=simple
ExecStart=$INSTALL_DIR/rust-proxy $INSTALL_DIR/config.toml
Restart=always
RestartSec=3
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT

    sudo systemctl daemon-reload
    sudo systemctl enable rust-proxy
    sudo systemctl restart rust-proxy
    info "systemd: rust-proxy.service started and enabled"
}

# ─── Launchd plist (macOS) ───
setup_launchd() {
    [[ "$PLATFORM" != "macos" ]] && return

    PLIST_PATH="$HOME/Library/LaunchAgents/com.rust-proxy.plist"
    cat <<PLIST > "$PLIST_PATH"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.rust-proxy</string>
    <key>ProgramArguments</key>
    <array>
        <string>$INSTALL_DIR/rust-proxy</string>
        <string>$INSTALL_DIR/config.toml</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>/tmp/rust-proxy.log</string>
    <key>StandardErrorPath</key>
    <string>/tmp/rust-proxy.log</string>
</dict>
</plist>
PLIST

    launchctl unload "$PLIST_PATH" 2>/dev/null || true
    launchctl load "$PLIST_PATH"
    info "launchd: com.rust-proxy loaded"
}

# ─── Generate bot runner script ───
generate_bot_script() {
    SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

    if [[ "$PLATFORM" == "linux" ]]; then
        cat <<'SCRIPT' > "$SCRIPT_DIR/run-bot.sh"
#!/usr/bin/env bash
# Run the trading bot through rust-proxy sandbox
# All outbound traffic is forced through the proxy
# iptables ensures botuser can only reach localhost

BOT_PATH="${1:?Usage: run-bot.sh /path/to/bot}"

exec sudo -u botuser \
    env HTTP_PROXY=http://127.0.0.1:8888 \
        HTTPS_PROXY=http://127.0.0.1:8888 \
        ALL_PROXY=http://127.0.0.1:8888 \
        NO_PROXY=localhost,127.0.0.1 \
    "$BOT_PATH"
SCRIPT

    elif [[ "$PLATFORM" == "macos" ]]; then
        cat <<'SCRIPT' > "$SCRIPT_DIR/run-bot.sh"
#!/usr/bin/env bash
# Run the trading bot through rust-proxy sandbox
# sandbox-exec restricts outbound to localhost only

BOT_PATH="${1:?Usage: run-bot.sh /path/to/bot}"

SANDBOX_PROFILE='(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote ip "localhost:*"))
(allow network-outbound (remote unix-socket))'

exec env HTTP_PROXY=http://127.0.0.1:8888 \
         HTTPS_PROXY=http://127.0.0.1:8888 \
         ALL_PROXY=http://127.0.0.1:8888 \
         NO_PROXY=localhost,127.0.0.1 \
    sandbox-exec -p "$SANDBOX_PROFILE" "$BOT_PATH"
SCRIPT
    fi

    chmod +x "$SCRIPT_DIR/run-bot.sh"
    info "Generated run-bot.sh"
}

# ─── Verify ───
verify() {
    sleep 1

    if [[ "$PLATFORM" == "linux" ]]; then
        if sudo systemctl is-active --quiet rust-proxy; then
            info "rust-proxy is running"
        else
            error "rust-proxy failed to start. Check: journalctl -u rust-proxy"
        fi
    elif [[ "$PLATFORM" == "macos" ]]; then
        if pgrep -f "rust-proxy" >/dev/null; then
            info "rust-proxy is running"
        else
            warn "rust-proxy may not be running. Check: /tmp/rust-proxy.log"
        fi
    fi

    # Test proxy responds
    if curl -s --proxy "http://127.0.0.1:$PROXY_PORT" -o /dev/null -w "%{http_code}" "http://evil.com" 2>/dev/null | grep -q "403"; then
        info "Proxy correctly blocks unauthorized domains"
    else
        warn "Could not verify proxy blocking (curl may not be installed)"
    fi

    echo ""
    echo "═══════════════════════════════════════════════"
    echo "  Deployment complete!"
    echo ""
    echo "  Proxy:  127.0.0.1:$PROXY_PORT"
    echo "  Config: $INSTALL_DIR/config.toml"
    echo ""
    echo "  Run your bot:"
    echo "    ./run-bot.sh /path/to/your/bot"
    echo "═══════════════════════════════════════════════"
}

# ─── Main ───
detect_platform
build
install_files
create_users
setup_firewall

if [[ "$PLATFORM" == "linux" ]]; then
    setup_systemd
else
    setup_launchd
fi

generate_bot_script
verify
