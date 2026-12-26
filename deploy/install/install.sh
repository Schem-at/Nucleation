#!/usr/bin/env bash
# Nucleation MCP + Studio + CLI installer for macOS and Linux.
#
# Usage (from a local checkout or via curl):
#   ./deploy/install/install.sh [OPTIONS]
#   curl -fsSL https://raw.githubusercontent.com/Schem-at/Nucleation/master/deploy/install/install.sh | bash -s -- [OPTIONS]
#
# Installs into a fixed Nucleation workfolder (default: ~/.nucleation):
#   ~/.nucleation/
#   ├── bin/          nucleation-mcp, nucleation
#   ├── ui/           built Studio Web UI (Windows Overview + live 3D viewer)
#   ├── state/        persistent session.json
#   ├── logs/         daemon.log
#   ├── exports/      default exported schematics & renders
#   ├── library/      reusable custom hardware tiles
#   ├── config.json   persistent defaults (addr, ui_dir, pack)
#   └── uninstall.sh  self-contained uninstaller

set -euo pipefail

REPO_SLUG="Schem-at/Nucleation"
REPO_URL="https://github.com/${REPO_SLUG}.git"
LAUNCHD_LABEL="dev.nucleation.daemon"
LAUNCHD_TRAY_LABEL="dev.nucleation.tray"
SYSTEMD_UNIT="nucleation-daemon.service"

WORK_DIR="${NUCLEATION_HOME:-$HOME/.nucleation}"
ADDR="127.0.0.1:2565"
VERSION="latest"
FROM_SOURCE=0
INSTALL_CLI=1
INSTALL_UI=1
MODIFY_PATH=1
INSTALL_SERVICE=0
START_DAEMON=0
START_TRAY=0
SKIP_BUILD=0
SOURCE_DIR=""

if [ -t 1 ]; then
  C_BOLD=$'\033[1m'
  C_TEAL=$'\033[36m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_RESET=$'\033[0m'
else
  C_BOLD=""; C_TEAL=""; C_GREEN=""; C_YELLOW=""; C_RED=""; C_RESET=""
fi

info() { printf "%s==>%s %s\n" "${C_TEAL}${C_BOLD}" "${C_RESET}" "$*"; }
ok()   { printf "%s ✓ %s %s\n" "${C_GREEN}${C_BOLD}" "${C_RESET}" "$*"; }
warn() { printf "%s ! %s %s\n" "${C_YELLOW}${C_BOLD}" "${C_RESET}" "$*" >&2; }
die()  { printf "%s ✗ %s %s\n" "${C_RED}${C_BOLD}" "${C_RESET}" "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
Nucleation Installer (macOS & Linux)

OPTIONS:
  --work-dir DIR     Fixed Nucleation workfolder (default: ~/.nucleation or $NUCLEATION_HOME)
  --addr HOST:PORT   Default daemon HTTP/Studio address saved in config.json (default: 127.0.0.1:2565)
  --version TAG      Release version tag (default: latest)
  --from-source      Force building from source with cargo (auto-used inside a repo checkout)
  --source-dir DIR   Use an existing local Nucleation checkout directory
  --skip-build       Reuse already-compiled target/release binaries in a local checkout
  --no-cli           Install nucleation-mcp only (skip building/installing `nucleation` CLI)
  --no-ui            Skip building/installing Studio Web UI assets
  --no-path          Do not modify shell rc files (~/.zshrc, ~/.bashrc, etc.)
  --service          Install & start native OS background service (launchd + menu bar icon on macOS, systemd --user on Linux)
  --start            Start the background daemon right after installing
  --tray             Launch the macOS menu bar icon right after installing
  -h, --help         Show this help message
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --work-dir)     WORK_DIR="${2:?--work-dir requires a path}"; shift 2 ;;
    --addr)         ADDR="${2:?--addr requires HOST:PORT}"; shift 2 ;;
    --version)      VERSION="${2:?--version requires a tag}"; shift 2 ;;
    --from-source)  FROM_SOURCE=1; shift ;;
    --source-dir)   SOURCE_DIR="${2:?--source-dir requires a path}"; FROM_SOURCE=1; shift 2 ;;
    --skip-build)   SKIP_BUILD=1; FROM_SOURCE=1; shift ;;
    --no-cli)       INSTALL_CLI=0; shift ;;
    --no-ui)        INSTALL_UI=0; shift ;;
    --no-path)      MODIFY_PATH=0; shift ;;
    --service)      INSTALL_SERVICE=1; shift ;;
    --start)        START_DAEMON=1; shift ;;
    --tray)         START_TRAY=1; shift ;;
    -h|--help)      usage; exit 0 ;;
    *)              die "Unknown option: $1 (pass --help)" ;;
  esac
done

# Expand leading tilde if passed literally
case "$WORK_DIR" in
  "~") WORK_DIR="$HOME" ;;
  "~/"*) WORK_DIR="$HOME/${WORK_DIR#~/}" ;;
esac

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS" in
  Darwin) OS_TAG="macos" ;;
  Linux)  OS_TAG="linux" ;;
  *)      die "Unsupported OS for install.sh: $OS (use deploy/install/install.ps1 on Windows)" ;;
esac
case "$ARCH" in
  arm64|aarch64) ARCH_TAG="aarch64" ;;
  x86_64|amd64)  ARCH_TAG="x86_64" ;;
  *)             die "Unsupported architecture: $ARCH" ;;
esac

# Detect local repo checkout automatically if run from repo
if [ -z "$SOURCE_DIR" ]; then
  SCRIPT_PATH="${BASH_SOURCE[0]:-}"
  if [ -n "$SCRIPT_PATH" ] && [ -f "$SCRIPT_PATH" ]; then
    CANDIDATE="$(cd "$(dirname "$SCRIPT_PATH")/../.." && pwd)"
    if [ -f "$CANDIDATE/Cargo.toml" ] && [ -d "$CANDIDATE/services/mcp" ]; then
      SOURCE_DIR="$CANDIDATE"
      FROM_SOURCE=1
    fi
  elif [ -f "$PWD/Cargo.toml" ] && [ -d "$PWD/services/mcp" ]; then
    SOURCE_DIR="$PWD"
    FROM_SOURCE=1
  fi
fi

BIN_DIR="$WORK_DIR/bin"
UI_DIR="$WORK_DIR/ui"
STATE_DIR="$WORK_DIR/state"
LOGS_DIR="$WORK_DIR/logs"
EXPORTS_DIR="$WORK_DIR/exports"
LIBRARY_DIR="$WORK_DIR/library"

info "Preparing Nucleation workfolder at $WORK_DIR"
mkdir -p "$BIN_DIR" "$STATE_DIR" "$LOGS_DIR" "$EXPORTS_DIR" "$LIBRARY_DIR"

# Stop running daemon and menu bar icon gracefully before replacing binaries
if [ -x "$BIN_DIR/nucleation-mcp" ] && [ -f "$WORK_DIR/daemon.json" ]; then
  info "Stopping running daemon before upgrading binaries"
  "$BIN_DIR/nucleation-mcp" daemon stop --work-dir "$WORK_DIR" || true
fi
if [ "$OS_TAG" = "macos" ]; then
  pkill -f "$BIN_DIR/nucleation-mcp tray" 2>/dev/null || true
fi

TEMP_DIR=""
cleanup() {
  if [ -n "$TEMP_DIR" ] && [ -d "$TEMP_DIR" ]; then
    rm -rf "$TEMP_DIR"
  fi
}
trap cleanup EXIT

try_download_release() {
  command -v curl >/dev/null 2>&1 || return 1
  local asset="nucleation-mcp-${OS_TAG}-${ARCH_TAG}.tar.gz"
  local url
  if [ "$VERSION" = "latest" ]; then
    url="https://github.com/${REPO_SLUG}/releases/latest/download/${asset}"
  else
    url="https://github.com/${REPO_SLUG}/releases/download/${VERSION}/${asset}"
  fi

  TEMP_DIR="$(mktemp -d)"
  info "Checking GitHub Releases for prebuilt bundle (${asset})"
  if curl -fsSL --retry 2 -o "$TEMP_DIR/$asset" "$url" 2>/dev/null; then
    tar -xzf "$TEMP_DIR/$asset" -C "$TEMP_DIR"
    if [ -f "$TEMP_DIR/nucleation-mcp" ]; then
      install -m 755 "$TEMP_DIR/nucleation-mcp" "$BIN_DIR/nucleation-mcp"
      if [ "$INSTALL_CLI" -eq 1 ] && [ -f "$TEMP_DIR/nucleation" ]; then
        install -m 755 "$TEMP_DIR/nucleation" "$BIN_DIR/nucleation"
      fi
      if [ "$INSTALL_UI" -eq 1 ] && [ -d "$TEMP_DIR/ui" ]; then
        rm -rf "$UI_DIR"
        cp -R "$TEMP_DIR/ui" "$UI_DIR"
      fi
      ok "Installed prebuilt release bundle"
      printf "%s\n" "$VERSION" > "$WORK_DIR/version.txt"
      return 0
    fi
  fi
  return 1
}

build_from_source() {
  command -v cargo >/dev/null 2>&1 || die "cargo is required to build from source (install Rust from https://rustup.rs)"
  if [ -z "$SOURCE_DIR" ]; then
    command -v git >/dev/null 2>&1 || die "git is required to clone $REPO_URL"
    TEMP_DIR="${TEMP_DIR:-$(mktemp -d)}"
    SOURCE_DIR="$TEMP_DIR/Nucleation"
    info "Cloning $REPO_URL (shallow)"
    git clone --depth 1 "$REPO_URL" "$SOURCE_DIR"
  fi

  if [ "$SKIP_BUILD" -eq 0 ]; then
    info "Building nucleation-mcp (release)"
    (cd "$SOURCE_DIR" && cargo build --release --locked -p nucleation-mcp)
    if [ "$INSTALL_CLI" -eq 1 ]; then
      info "Building nucleation CLI with mcp-http (release)"
      (cd "$SOURCE_DIR" && cargo build --release --locked -p nucleation-cli --features mcp-http)
    fi
  fi

  [ -f "$SOURCE_DIR/target/release/nucleation-mcp" ] || die "Missing $SOURCE_DIR/target/release/nucleation-mcp"
  install -m 755 "$SOURCE_DIR/target/release/nucleation-mcp" "$BIN_DIR/nucleation-mcp"
  ok "Installed $BIN_DIR/nucleation-mcp"

  if [ "$INSTALL_CLI" -eq 1 ] && [ -f "$SOURCE_DIR/target/release/nucleation" ]; then
    install -m 755 "$SOURCE_DIR/target/release/nucleation" "$BIN_DIR/nucleation"
    ok "Installed $BIN_DIR/nucleation"
  fi

  if [ "$INSTALL_UI" -eq 1 ]; then
    local ui_src="$SOURCE_DIR/services/mcp/ui"
    if [ ! -f "$ui_src/dist/index.html" ] && [ -f "$ui_src/package.json" ]; then
      if command -v npm >/dev/null 2>&1; then
        info "Building Studio Web UI"
        (cd "$ui_src" && ([ -d node_modules ] || npm ci) && npm run build)
      else
        warn "npm not found; skipping Studio Web UI build (install Node.js to build UI)"
      fi
    fi
    if [ -f "$ui_src/dist/index.html" ]; then
      rm -rf "$UI_DIR"
      mkdir -p "$UI_DIR"
      cp -R "$ui_src/dist/." "$UI_DIR/"
      ok "Installed Studio Web UI -> $UI_DIR"
    fi
  fi

  if [ -f "$SOURCE_DIR/deploy/install/install.sh" ]; then
    install -m 755 "$SOURCE_DIR/deploy/install/install.sh" "$WORK_DIR/install.sh"
  fi
  if [ -f "$SOURCE_DIR/deploy/install/uninstall.sh" ]; then
    install -m 755 "$SOURCE_DIR/deploy/install/uninstall.sh" "$WORK_DIR/uninstall.sh"
  fi
  if command -v git >/dev/null 2>&1 && git -C "$SOURCE_DIR" describe --tags --always >/dev/null 2>&1; then
    git -C "$SOURCE_DIR" describe --tags --always > "$WORK_DIR/version.txt"
  fi
}

if [ "$FROM_SOURCE" -eq 1 ]; then
  build_from_source
else
  if ! try_download_release; then
    warn "No prebuilt bundle found for ${OS_TAG}-${ARCH_TAG}; falling back to building from source"
    build_from_source
  fi
fi

# Persist default config (addr + ui_dir) using the installed binary itself
info "Configuring workfolder defaults in $WORK_DIR/config.json"
CFG_ARGS=(daemon config --work-dir "$WORK_DIR" --set-addr "$ADDR")
if [ -f "$UI_DIR/index.html" ]; then
  CFG_ARGS+=(--set-ui-dir "$UI_DIR")
fi
"$BIN_DIR/nucleation-mcp" "${CFG_ARGS[@]}" >/dev/null
ok "Saved defaults to $WORK_DIR/config.json"

# Ensure install.sh and uninstall.sh exist in $WORK_DIR even for remote installs
if [ ! -f "$WORK_DIR/install.sh" ] && command -v curl >/dev/null 2>&1; then
  curl -fsSL "https://raw.githubusercontent.com/${REPO_SLUG}/master/deploy/install/install.sh" \
    -o "$WORK_DIR/install.sh" 2>/dev/null && chmod +x "$WORK_DIR/install.sh" || true
fi
if [ ! -f "$WORK_DIR/uninstall.sh" ] && command -v curl >/dev/null 2>&1; then
  curl -fsSL "https://raw.githubusercontent.com/${REPO_SLUG}/master/deploy/install/uninstall.sh" \
    -o "$WORK_DIR/uninstall.sh" 2>/dev/null && chmod +x "$WORK_DIR/uninstall.sh" || true
fi

# Add ~/.nucleation/bin to shell PATH cleanly using tagged markers
add_path_to_rc() {
  local rc="$1"
  local line="$2"
  [ -n "$rc" ] || return 0
  mkdir -p "$(dirname "$rc")"
  touch "$rc"
  if grep -q "# >>> nucleation >>>" "$rc" 2>/dev/null; then
    # Replace existing block cleanly
    local tmp
    tmp="$(mktemp)"
    awk '
      /# >>> nucleation >>>/ { skip=1; next }
      /# <<< nucleation <<</ { skip=0; next }
      !skip { print }
    ' "$rc" > "$tmp"
    mv "$tmp" "$rc"
  fi
  {
    printf "\n# >>> nucleation >>>\n"
    printf "%s\n" "$line"
    printf "# <<< nucleation <<<\n"
  } >> "$rc"
  ok "Updated PATH in $rc"
}

if [ "$MODIFY_PATH" -eq 1 ]; then
  SHELL_NAME="$(basename "${SHELL:-sh}")"
  EXPORT_BLOCK="export NUCLEATION_HOME=\"$WORK_DIR\"
case \":\$PATH:\" in *\":$BIN_DIR:\"*) ;; *) export PATH=\"$BIN_DIR:\$PATH\" ;; esac"
  case "$SHELL_NAME" in
    zsh)  add_path_to_rc "$HOME/.zshrc" "$EXPORT_BLOCK" ;;
    bash)
      if [ "$OS_TAG" = "macos" ] && [ -f "$HOME/.bash_profile" ]; then
        add_path_to_rc "$HOME/.bash_profile" "$EXPORT_BLOCK"
      else
        add_path_to_rc "$HOME/.bashrc" "$EXPORT_BLOCK"
      fi
      ;;
    fish)
      add_path_to_rc "$HOME/.config/fish/config.fish" \
        "set -gx NUCLEATION_HOME \"$WORK_DIR\"; fish_add_path -g \"$BIN_DIR\""
      ;;
    *)    add_path_to_rc "$HOME/.profile" "$EXPORT_BLOCK" ;;
  esac
fi

install_os_service() {
  if [ "$OS_TAG" = "macos" ]; then
    local plist="$HOME/Library/LaunchAgents/${LAUNCHD_LABEL}.plist"
    mkdir -p "$HOME/Library/LaunchAgents"
    cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${BIN_DIR}/nucleation-mcp</string>
    <string>--http</string>
    <string>${ADDR}</string>
    <string>--work-dir</string>
    <string>${WORK_DIR}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>${LOGS_DIR}/daemon.log</string>
  <key>StandardErrorPath</key>
  <string>${LOGS_DIR}/daemon.log</string>
</dict>
</plist>
EOF
    launchctl unload "$plist" 2>/dev/null || true
    launchctl load -w "$plist"
    ok "Installed & loaded macOS LaunchAgent ($plist)"

    local tray_plist="$HOME/Library/LaunchAgents/${LAUNCHD_TRAY_LABEL}.plist"
    cat > "$tray_plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LAUNCHD_TRAY_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${BIN_DIR}/nucleation-mcp</string>
    <string>tray</string>
    <string>--work-dir</string>
    <string>${WORK_DIR}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>${LOGS_DIR}/tray.log</string>
  <key>StandardErrorPath</key>
  <string>${LOGS_DIR}/tray.log</string>
</dict>
</plist>
EOF
    launchctl unload "$tray_plist" 2>/dev/null || true
    launchctl load -w "$tray_plist"
    ok "Installed & loaded macOS menu bar LaunchAgent ($tray_plist)"
  elif [ "$OS_TAG" = "linux" ]; then
    command -v systemctl >/dev/null 2>&1 || die "systemctl not found for --service on Linux"
    local unit_dir="$HOME/.config/systemd/user"
    local unit="$unit_dir/${SYSTEMD_UNIT}"
    mkdir -p "$unit_dir"
    cat > "$unit" <<EOF
[Unit]
Description=Nucleation MCP + Studio Daemon
After=network.target

[Service]
Type=simple
ExecStart=${BIN_DIR}/nucleation-mcp --http ${ADDR} --work-dir ${WORK_DIR}
Restart=on-failure
RestartSec=2
StandardOutput=append:${LOGS_DIR}/daemon.log
StandardError=append:${LOGS_DIR}/daemon.log

[Install]
WantedBy=default.target
EOF
    systemctl --user daemon-reload
    systemctl --user enable --now "${SYSTEMD_UNIT}"
    ok "Installed & started systemd user service ($unit)"
  fi
}

if [ "$INSTALL_SERVICE" -eq 1 ]; then
  info "Registering background OS service"
  install_os_service
elif [ "$START_DAEMON" -eq 1 ]; then
  info "Starting Nucleation background daemon"
  "$BIN_DIR/nucleation-mcp" daemon start --work-dir "$WORK_DIR" --addr "$ADDR"
fi

if [ "$START_TRAY" -eq 1 ] && [ "$INSTALL_SERVICE" -eq 0 ]; then
  if [ "$OS_TAG" = "macos" ]; then
    info "Launching macOS menu bar icon"
    "$BIN_DIR/nucleation-mcp" tray --work-dir "$WORK_DIR" --background
  else
    warn "--tray is only supported on macOS and Windows; use Studio Overview on Linux"
  fi
fi

printf "\n%sNucleation installed successfully!%s\n" "${C_GREEN}${C_BOLD}" "${C_RESET}"
printf "  Workfolder : %s\n" "$WORK_DIR"
printf "  Binaries   : %s\n" "$BIN_DIR"
[ -f "$UI_DIR/index.html" ] && printf "  Studio UI  : %s\n" "$UI_DIR"
printf "  Uninstaller: %s/uninstall.sh\n\n" "$WORK_DIR"
printf "Quick start (open a new shell or run \`export PATH=\"%s:\$PATH\"\`):\n" "$BIN_DIR"
printf "  nucleation-mcp daemon start --open     # launch daemon + Studio Windows Overview\n"
[ "$OS_TAG" = "macos" ] && printf "  nucleation-mcp tray --start -d         # launch macOS menu bar icon + daemon\n"
printf "  nucleation-mcp daemon status           # view health, workfolder & open windows\n"
printf "  nucleation-mcp daemon windows          # list all workspaces & direct URLs\n"
printf "  nucleation-mcp update                  # update to the latest GitHub Release\n"
printf "  nucleation-mcp daemon stop             # gracefully flush state & stop\n"
