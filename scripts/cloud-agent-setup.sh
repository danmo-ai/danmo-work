#!/usr/bin/env bash
# Idempotent Cloud Agent bootstrap for Danmo Work (Rust stack).
#
# Prepares a fresh checkout so `make dev-server` / `make dev` works:
#   - installs the pinned Rust toolchain when missing
#   - checks out the sibling danmo-ui and danmo-agent repos
#   - seeds ~/.danmo-work/config.yaml from config.example.yaml
#
# Safe to run repeatedly and against cached/partial state.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PARENT_DIR="${REPO_DIR%/*}"
DANMO_UI_REPO="https://github.com/danmo-ai/danmo-ui.git"
DANMO_AGENT_REPO="https://github.com/danmo-ai/danmo-agent.git"
DANMO_UI_DIR="$PARENT_DIR/danmo-ui"
DANMO_AGENT_DIR="$PARENT_DIR/danmo-agent"

log() { printf '==> %s\n' "$*"; }

install_rust() {
  if command -v cargo >/dev/null 2>&1; then
    log "Rust already installed ($(cargo --version))"
    return
  fi
  log "Installing rustup"
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --default-toolchain 1.100.1 --profile minimal
  # shellcheck disable=SC1091
  source "${CARGO_HOME:-$HOME/.cargo}/env"
}

checkout_sibling() {
  local repo_url="$1" dest="$2" name="$3"
  if [[ ! -d "$dest/.git" ]]; then
    log "Cloning $name into $dest"
    mkdir -p "$(dirname "$dest")"
    git clone --depth 1 "$repo_url" "$dest"
  else
    log "$name already present; refreshing"
    git -C "$dest" pull --ff-only || true
  fi
}

seed_config() {
  local home_dir="${WORK_HOME:-$HOME/.danmo-work}"
  mkdir -p "$home_dir"
  if [[ ! -f "$home_dir/config.yaml" ]]; then
    log "Seeding $home_dir/config.yaml from config.example.yaml"
    cp "$REPO_DIR/config.example.yaml" "$home_dir/config.yaml"
  else
    log "Config already present at $home_dir/config.yaml"
  fi
}

install_rust
checkout_sibling "$DANMO_UI_REPO" "$DANMO_UI_DIR" "danmo-ui"
checkout_sibling "$DANMO_AGENT_REPO" "$DANMO_AGENT_DIR" "danmo-agent"
seed_config

log "Setup complete. Start the Rust stack with: make dev-server (or make dev)"