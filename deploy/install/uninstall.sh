#!/usr/bin/env bash
# Nucleation MCP + Studio + CLI uninstaller for macOS and Linux.
#
# Preserves your workspaces, exports, and hardware library by default!
# Pass --purge to remove the entire ~/.nucleation workfolder as well.
#
# Usage:
#   ~/.nucleation/uninstall.sh [--work-dir DIR] [--purge] [--yes]

set -euo pipefail

LAUNCHD_LABEL="dev.nucleation.daemon"
LAUNCHD_TRAY_LABEL="dev.nucleation.tray"
SYSTEMD_UNIT="nucleation-daemon.service"

WORK_DIR="${NUCLEATION_HOME:-$HOME/.nucleation}"
PURGE=0
ASSUME_YES=0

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
Nucleation Uninstaller (macOS & Linux)

OPTIONS:
  --work-dir DIR   Target Nucleation workfolder (default: ~/.nucleation or $NUCLEATION_HOME)
  --purge          Also delete workspaces, state, logs, exports, config, and library inside workfolder
  -y, --yes        Skip confirmation prompt for --purge
  -h, --help       Show this help message
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --work-dir) WORK_DIR="${2:?--work-dir requires a path}"; shift 2 ;;
    --purge)    PURGE=1; shift ;;
    -y|--yes)   ASSUME_YES=1; shift ;;
    -h|--help)  usage; exit 0 ;;
    *)          die "Unknown option: $1 (pass --help)" ;;
  esac
done

case "$WORK_DIR" in
  "~") WORK_DIR="$HOME" ;;
  "~/"*) WORK_DIR="$HOME/${WORK_DIR#~/}" ;;
esac

# Safety guard against dangerous paths
if [ -z "$WORK_DIR" ] || [ "$WORK_DIR" = "/" ] || [ "$WORK_DIR" = "$HOME" ]; then
  die "Refusing to uninstall unsafe workfolder path: '$WORK_DIR'"
fi

OS="$(uname -s)"

# 1. Unload and remove native OS background service (and macOS menu bar icon) if installed
if [ "$OS" = "Darwin" ]; then
  for lbl in "$LAUNCHD_TRAY_LABEL" "$LAUNCHD_LABEL"; do
    PLIST="$HOME/Library/LaunchAgents/${lbl}.plist"
    if [ -f "$PLIST" ]; then
      info "Unloading macOS LaunchAgent ($PLIST)"
      launchctl unload "$PLIST" 2>/dev/null || true
      rm -f "$PLIST"
      ok "Removed LaunchAgent ($lbl)"
    fi
  done
  pkill -f "$WORK_DIR/bin/nucleation-mcp tray" 2>/dev/null || true
elif [ "$OS" = "Linux" ]; then
  UNIT="$HOME/.config/systemd/user/${SYSTEMD_UNIT}"
  if [ -f "$UNIT" ]; then
    info "Stopping & disabling systemd user service ($UNIT)"
    if command -v systemctl >/dev/null 2>&1; then
      systemctl --user disable --now "${SYSTEMD_UNIT}" 2>/dev/null || true
      systemctl --user daemon-reload 2>/dev/null || true
    fi
    rm -f "$UNIT"
    ok "Removed systemd user service"
  fi
fi

# 2. Gracefully stop running daemon
if [ -x "$WORK_DIR/bin/nucleation-mcp" ] && [ -f "$WORK_DIR/daemon.json" ]; then
  info "Stopping running Nucleation daemon"
  "$WORK_DIR/bin/nucleation-mcp" daemon stop --work-dir "$WORK_DIR" || true
fi
rm -f "$WORK_DIR/daemon.json"

# 3. Remove binaries and Studio UI bundle
if [ -d "$WORK_DIR/bin" ]; then
  rm -rf "${WORK_DIR:?}/bin"
  ok "Removed binaries ($WORK_DIR/bin)"
fi
if [ -d "$WORK_DIR/ui" ]; then
  rm -rf "${WORK_DIR:?}/ui"
  ok "Removed Studio UI ($WORK_DIR/ui)"
fi

# 4. Strip tagged PATH block from shell rc files
strip_rc_block() {
  local rc="$1"
  [ -f "$rc" ] || return 0
  if grep -q "# >>> nucleation >>>" "$rc" 2>/dev/null; then
    local tmp
    tmp="$(mktemp)"
    awk '
      /# >>> nucleation >>>/ { skip=1; next }
      /# <<< nucleation <<</ { skip=0; next }
      !skip { print }
    ' "$rc" > "$tmp"
    mv "$tmp" "$rc"
    ok "Cleaned PATH block from $rc"
  fi
}

for rc in \
  "$HOME/.zshrc" \
  "$HOME/.bashrc" \
  "$HOME/.bash_profile" \
  "$HOME/.profile" \
  "$HOME/.config/fish/config.fish"; do
  strip_rc_block "$rc"
done

# 5. Optionally purge user data
if [ "$PURGE" -eq 1 ]; then
  if [ "$ASSUME_YES" -eq 0 ] && [ -t 0 ]; then
    printf "%sDelete all Nucleation data in %s (state, exports, library, logs, config)? [y/N] %s" \
      "${C_YELLOW}${C_BOLD}" "$WORK_DIR" "${C_RESET}"
    read -r reply
    case "$reply" in
      y|Y|yes|YES) ;;
      *) warn "Purge cancelled; user data preserved at $WORK_DIR"; exit 0 ;;
    esac
  fi
  rm -rf "$WORK_DIR"
  ok "Purged workfolder $WORK_DIR"
else
  rm -f "$WORK_DIR/uninstall.sh"
  printf "\n%sNucleation uninstalled.%s\n" "${C_GREEN}${C_BOLD}" "${C_RESET}"
  printf "Your workspaces, exports, and hardware library were preserved in:\n  %s\n" "$WORK_DIR"
  printf "To delete all saved data as well, re-run with --purge or remove that folder.\n"
fi
