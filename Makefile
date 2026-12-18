APP_NAME := danmo-work
SERVER_BIN := $(CURDIR)/out/server/$(APP_NAME)
GO_SERVER_BIN := $(CURDIR)/out/server/$(APP_NAME)-go
CLI_BIN := $(CURDIR)/out/server/$(APP_NAME)-cli
TUI_BIN := $(CURDIR)/out/server/$(APP_NAME)-tui
RUST_DIR := $(CURDIR)/server-rust
NATIVE_DIR := $(CURDIR)/native
RUST_SERVER_BIN := $(RUST_DIR)/target/debug/danmo-work-server
RUST_SERVER_RELEASE_BIN := $(RUST_DIR)/target/release/danmo-work-server
NATIVE_BIN := $(NATIVE_DIR)/target/debug/danmo-work-native
RUST_SERVER_OUT = $(OUT_DIR)/server/danmo-work-server
FRONTEND_DIR := $(CURDIR)/frontend
OUT_DIR := $(CURDIR)/out
FRONTEND_DIST := $(OUT_DIR)/frontend/dist
RELEASE_VERSION ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
LDFLAGS := -w -s -X 'danmo-work/server/api/v1.Version=$(RELEASE_VERSION)'
CARGO ?= cargo
RUST_TOOLCHAIN ?= +1.100.1
CARGO_RUST := $(CARGO) $(RUST_TOOLCHAIN)

export DQ_APP_NAME := $(APP_NAME)

.PHONY: help backend backend-rust backend-go dev-web dev-desktop dev-native dev-cli dev-tui stop \
	frontend-install frontend-dev frontend-build frontend-typecheck test-frontend \
	check-layers test test-rust test-rust-server test-rust-native test-go test-integration \
	fmt-rust clippy-rust check-rust \
	build-server build-rust-server build-rust-server-release build-native build-rust build-sidecar \
	build-go build-go-server build-cli build-tui build build-all clean clean-rust \
	build-env-tar build-env-tar-desktop fetch-ripgrep \
	pack-prereqs pack-macos-desktop pack-linux-desktop pack-windows-desktop \
	pack-native-macos pack-native-linux pack-native-windows \
	set-release-secrets \
	diff-rest diff-turn diff-sandbox \
	eval-harbor-bin eval-harbor-base eval-harbor-sync-tb2 eval-harbor-smoke eval-harbor-suite eval-harbor-compare

EVAL_BIN_DIR := $(OUT_DIR)/eval
EVAL_CLI_BIN := $(EVAL_BIN_DIR)/danmo-work-cli
# Podman on Apple Silicon typically runs linux/arm64; Linux x86 hosts use amd64.
EVAL_GOARCH ?= $(shell uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
# First synced TB2 task (after `make eval-harbor-sync-tb2`); override with HARBOR_TASK=...
HARBOR_TASK ?= $(shell ls -1d $(CURDIR)/evals/dq_harbor/tasks/*/ 2>/dev/null | head -1 | sed 's:/*$$::')
HARBOR_MODEL ?= $(WORK_MODEL)
# Harbor 0.19 has no built-in "podman" env; use docker API against Podman via DOCKER_HOST.
HARBOR_ENV ?= docker
PODMAN_BIN ?= $(shell command -v podman 2>/dev/null || echo /opt/podman/bin/podman)

help:
	@echo "Danmo Work"
	@echo ""
	@echo "Dev (Rust stack by default):"
	@echo "  backend       Start Rust backend only (:7801, server-rust + embedded agent)"
	@echo "  backend-rust  Alias for backend"
	@echo "  backend-go    Legacy Go backend only (:7801, frozen reference)"
	@echo "  dev-web       Rust backend + Vite (browser :5801)"
	@echo "  dev-desktop   Rust backend + Tauri webview (set SKIP_BACKEND=1 to use external backend)"
	@echo "  dev-native    Rust backend + native Rust UI (danmo-ui, SSE + composer)"
	@echo "  dev-cli       Run Go CLI directly (legacy reference, no server needed)"
	@echo "  dev-tui       Run Go TUI directly (legacy reference, no server needed)"
	@echo "  stop          Stop all dev processes"
	@echo ""
	@echo "Frontend:  frontend-install | frontend-dev | frontend-build | frontend-typecheck | test-frontend"
	@echo "Rust check: fmt-rust | clippy-rust | test-rust | check-rust"
	@echo "Test:      test (= test-rust) | test-rust-server | test-rust-native | test-go | test-integration | test-frontend"
	@echo "Diff:      diff-rest | diff-turn | diff-sandbox   (GO_DIFF_BIN=... overrides reference binary)"
	@echo "Build:     build | build-all | build-rust | build-server | build-rust-server | build-rust-server-release | build-native | build-sidecar"
	@echo "           build-go | build-go-server | build-cli | build-tui | build-env-tar | fetch-ripgrep | clean | clean-rust"
	@echo "Release:   pack-native-macos | pack-native-linux | pack-native-windows   (Rust native shell + Rust backend)"
	@echo "Reference: pack-macos-desktop | pack-linux-desktop | pack-windows-desktop   (web UI + Tauri shell, Rust backend)"
	@echo "Eval:      eval-harbor-bin | eval-harbor-base | eval-harbor-sync-tb2 | eval-harbor-smoke | eval-harbor-suite | eval-harbor-compare"

# Rust backend only (server-rust + embedded danmo-agent)
backend: backend-rust

backend-rust:
	@chmod +x scripts/*.sh
	@./scripts/start_rust_backend.sh

# Legacy Go reference backend (frozen source / differential comparison)
backend-go:
	@chmod +x scripts/*.sh
	@./scripts/start_backend.sh

# Web browser development (Rust backend + Vite)
dev-web:
	@chmod +x scripts/*.sh
	@./scripts/start_web.sh

# Desktop Tauri development (Rust backend + Rust sidecar + webview)
dev-desktop:
	@chmod +x scripts/*.sh
	@./scripts/start_desktop.sh

# Native Rust UI (Rust backend + danmo-ui, SSE + composer)
dev-native:
	@chmod +x scripts/*.sh
	@./scripts/start_native.sh

# CLI (no server needed)
dev-cli:
	go run ./cli

# TUI (no server needed)
dev-tui:
	go run ./tui

stop:
	@chmod +x scripts/*.sh
	@./scripts/stop.sh

frontend-install:
	cd $(FRONTEND_DIR) && npm install

frontend-dev: frontend-install
	cd $(FRONTEND_DIR) && npm run dev

frontend-build: frontend-install
	cd $(FRONTEND_DIR) && npm run build

frontend-typecheck: frontend-install
	cd $(FRONTEND_DIR) && npm run typecheck

test-frontend: frontend-install
	cd $(FRONTEND_DIR) && npm test

check-layers:
	go run scripts/check_layers.go

# Default test target: Rust server + native UI tests.
test: test-rust

test-rust: test-rust-server test-rust-native

test-rust-server:
	@echo "==> cargo test server-rust"
	@cd $(RUST_DIR) && $(CARGO_RUST) test --all-targets --offline

test-rust-native:
	@echo "==> cargo test native"
	@cd $(NATIVE_DIR) && $(CARGO_RUST) test --all-targets --offline

fmt-rust:
	@cd $(RUST_DIR) && $(CARGO_RUST) fmt --all -- --check
	@cd $(NATIVE_DIR) && $(CARGO_RUST) fmt --all -- --check

clippy-rust:
	@cd $(RUST_DIR) && $(CARGO_RUST) clippy --all-targets --offline -- -D warnings
	@cd $(RUST_DIR) && $(CARGO_RUST) clippy --all-targets --offline --features sandbox_linux_check,sandbox_windows_check -- -D warnings
	@cd $(NATIVE_DIR) && $(CARGO_RUST) clippy --all-targets --offline -- -D warnings

check-rust: fmt-rust clippy-rust test-rust

# Legacy Go reference tests.
test-go: check-layers
	go test ./... -count=1

test-integration:
	go test ./test/integration/... -count=1

# Rust server (debug) + copy to out/server for convenience.
build-rust-server:
	@echo "==> cargo build server-rust (debug)"
	@cd $(RUST_DIR) && $(CARGO_RUST) build --offline

build-rust-server-release:
	@echo "==> cargo build server-rust (release)"
	@cd $(RUST_DIR) && CARGO_TARGET_DIR="$(RUST_DIR)/target" $(CARGO_RUST) build --release --offline

build-server: build-rust-server
	@mkdir -p $(OUT_DIR)/server
	@cp -f $(RUST_SERVER_BIN) $(RUST_SERVER_OUT)
	@echo "==> Rust backend: $(RUST_SERVER_OUT)"

build-native:
	@echo "==> cargo build native (debug)"
	@cd $(NATIVE_DIR) && $(CARGO_RUST) build --offline

build-rust: build-server build-native

# Tauri sidecar (Rust backend) for desktop/WebView packs.
build-sidecar:
	@chmod +x scripts/*.sh
	@./scripts/build_sidecar.sh

# Legacy Go reference binaries.
build-go: build-go-server build-cli build-tui

build-go-server:
	@mkdir -p $(OUT_DIR)/server
	@if [ "$$(uname -s)" = Darwin ]; then \
		xcrun clang -O2 -Wall -Wextra -Werror -o $(OUT_DIR)/server/dq-darwin-input core/runtime/computer/native/darwin_input.c -framework ApplicationServices -framework CoreFoundation -framework Carbon; \
		mkdir -p "$$HOME/.danmo-work/bin"; cp $(OUT_DIR)/server/dq-darwin-input "$$HOME/.danmo-work/bin/dq-darwin-input"; \
	fi
	go build -trimpath -ldflags "$(LDFLAGS)" -o $(GO_SERVER_BIN) ./server

build-cli:
	@mkdir -p $(OUT_DIR)/server
	go build -trimpath -ldflags "$(LDFLAGS)" -o $(CLI_BIN) ./cli

build-tui:
	@mkdir -p $(OUT_DIR)/server
	go build -trimpath -ldflags "$(LDFLAGS)" -o $(TUI_BIN) ./tui

# Default build: web frontend + Rust server + native shell.
build build-all: frontend-build build-rust

clean:
	rm -rf $(OUT_DIR)

clean-rust:
	cd $(RUST_DIR) && $(CARGO_RUST) clean
	cd $(NATIVE_DIR) && $(CARGO_RUST) clean

# Rust/Go differential regressions (build reference Go server if GO_DIFF_BIN unset).
GO_DIFF_BIN ?= $(GO_SERVER_BIN)
diff-rest: build-server build-go-server
	python3 $(RUST_DIR)/scripts/rest_differential.py --go-bin $(GO_DIFF_BIN) --rust-bin $(RUST_SERVER_BIN)

diff-turn: build-server build-go-server
	python3 $(RUST_DIR)/scripts/turn_differential.py --go-bin $(GO_DIFF_BIN) --rust-bin $(RUST_SERVER_BIN)

diff-sandbox: build-server build-go-server
	python3 $(RUST_DIR)/scripts/sandbox_differential.py --go-bin $(GO_DIFF_BIN) --rust-bin $(RUST_SERVER_BIN)

pack-prereqs:
	@command -v npm >/dev/null 2>&1 || (echo "npm not found" >&2; exit 1)
	@command -v cargo >/dev/null 2>&1 || (echo "cargo not found" >&2; exit 1)
	@echo "pack-prereqs OK"

# Native desktop installers (Rust/egui shell in native/ + bundled Rust backend).
# Artifacts: out/desktop/native/ (dmg / AppImage+deb / setup.exe+zip).
pack-native-macos:
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_native_macos.sh

pack-native-linux:
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_native_linux.sh

pack-native-windows:
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_native_windows.sh

# Web UI + Tauri shell packs — reference implementation, still ships the Rust backend sidecar.
pack-macos-desktop: pack-prereqs frontend-build
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_desktop_macos.sh

# 写入发布 secrets（macOS 证书从钥匙串导出，无需 p12）：make set-release-secrets
set-release-secrets:
	@chmod +x scripts/*.sh
	@./scripts/gh_set_release_secrets.sh $(if $(P12),--p12 "$(P12)")

# Bundled agent OCI image → out/env/danmo-work-env-linux-<arch>.tar.gz (no registry).
# Set DQ_ENV_PROFILE=desktop for the Ubuntu desktop + Chromium CDP image.
build-env-tar:
	@chmod +x scripts/*.sh
	@./scripts/build_env_tar.sh

# Desktop agent OCI image → out/env/danmo-work-env-desktop-linux-<arch>.tar.gz
build-env-tar-desktop:
	@chmod +x scripts/*.sh
	@DQ_ENV_PROFILE=desktop ./scripts/build_env_tar.sh

# Fetch the official ripgrep binary for the host platform → out/rg/<target>/ + ~/.danmo-work/bin/
# (grep tool engine; release packs stage it into the desktop bundle automatically).
fetch-ripgrep:
	@chmod +x scripts/*.sh
	@./scripts/fetch_ripgrep.sh

pack-linux-desktop: pack-prereqs frontend-build
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_desktop_linux.sh

pack-windows-desktop: pack-prereqs frontend-build
	@chmod +x scripts/*.sh
	@RELEASE_VERSION=$(RELEASE_VERSION) ./scripts/pack_desktop_windows.sh

# Cross-compile CLI for Harbor task containers (linux).
eval-harbor-bin:
	@mkdir -p $(EVAL_BIN_DIR)
	GOOS=linux GOARCH=$(EVAL_GOARCH) CGO_ENABLED=0 go build -trimpath -ldflags "$(LDFLAGS)" -o $(EVAL_CLI_BIN) ./cli
	@echo "built $(EVAL_CLI_BIN) (linux/$(EVAL_GOARCH))"

# Shared task image with nvm/Node/OpenCode/Python preinstalled (speeds OpenCode setup).
eval-harbor-base:
	@chmod +x $(CURDIR)/evals/dq_harbor/build_base_image.sh
	@$(CURDIR)/evals/dq_harbor/build_base_image.sh

# Download official terminal-bench@2.0 and rewrite task Dockerfiles to FROM dq-harbor-base:local.
eval-harbor-sync-tb2:
	@chmod +x $(CURDIR)/evals/dq_harbor/sync_tb2_tasks.sh
	@$(CURDIR)/evals/dq_harbor/sync_tb2_tasks.sh

# Smoke: oracle then DanQing on one synced TB2 task (HARBOR_TASK or first under tasks/).
# Requires: Podman, harbor, make eval-harbor-sync-tb2, LLM credentials.
eval-harbor-smoke: eval-harbor-sync-tb2 eval-harbor-base eval-harbor-bin
	@test -x "$(PODMAN_BIN)" || (echo "podman not found (tried $(PODMAN_BIN))" >&2; exit 1)
	@command -v harbor >/dev/null 2>&1 || (echo "harbor not found — install with: uv tool install harbor" >&2; exit 1)
	@test -n "$(HARBOR_MODEL)" || (echo "Set WORK_MODEL or HARBOR_MODEL (e.g. deepseek/deepseek-v4-flash)" >&2; exit 1)
	@test -n "$(HARBOR_TASK)" || (echo "no tasks — run make eval-harbor-sync-tb2" >&2; exit 1)
	chmod +x $(HARBOR_TASK)/tests/test.sh $(HARBOR_TASK)/solution/solve.sh
	@SOCK="$$($(PODMAN_BIN) machine inspect --format '{{.ConnectionInfo.PodmanSocket.Path}}' 2>/dev/null || true)"; \
	  if [ -n "$$SOCK" ]; then export DOCKER_HOST="unix://$$SOCK"; fi; \
	  export PATH="$(dir $(PODMAN_BIN)):$$PATH"; \
	  echo "==> oracle smoke on $(HARBOR_TASK) (env=$(HARBOR_ENV) DOCKER_HOST=$$DOCKER_HOST)"; \
	  harbor run --path $(HARBOR_TASK) --agent oracle --env $(HARBOR_ENV) --n-concurrent 1; \
	  echo "==> DanQing agent on $(HARBOR_TASK) model=$(HARBOR_MODEL)"; \
	  PYTHONPATH=$(CURDIR)/evals \
	  DANQING_CLI_BIN=$(EVAL_CLI_BIN) \
	  harbor run --path $(HARBOR_TASK) \
		--agent dq_harbor.agent:DanmoWorkAgent \
		--model $(HARBOR_MODEL) \
		--env $(HARBOR_ENV) \
		--n-concurrent 1 \
		$(if $(WORK_API_KEY),--ae WORK_API_KEY=$(WORK_API_KEY),) \
		$(if $(WORK_BASE_URL),--ae WORK_BASE_URL=$(WORK_BASE_URL),) \
		$(if $(OPENAI_API_KEY),--ae OPENAI_API_KEY=$(OPENAI_API_KEY),) \
		$(if $(ANTHROPIC_API_KEY),--ae ANTHROPIC_API_KEY=$(ANTHROPIC_API_KEY),) \
		$(if $(OPENAI_BASE_URL),--ae OPENAI_BASE_URL=$(OPENAI_BASE_URL),)

# Full Terminal-Bench 2.0 suite (~89 tasks under evals/dq_harbor/tasks/).
eval-harbor-suite: eval-harbor-sync-tb2 eval-harbor-bin
	@test -x "$(PODMAN_BIN)" || (echo "podman not found (tried $(PODMAN_BIN))" >&2; exit 1)
	@command -v harbor >/dev/null 2>&1 || (echo "harbor not found — install with: uv tool install harbor" >&2; exit 1)
	@test -n "$(HARBOR_MODEL)" || (echo "Set WORK_MODEL or HARBOR_MODEL" >&2; exit 1)
	chmod +x $(CURDIR)/evals/dq_harbor/run_suite.sh
	@SOCK="$$($(PODMAN_BIN) machine inspect --format '{{.ConnectionInfo.PodmanSocket.Path}}' 2>/dev/null || true)"; \
	  if [ -n "$$SOCK" ]; then export DOCKER_HOST="unix://$$SOCK"; fi; \
	  export PATH="$(dir $(PODMAN_BIN)):$$PATH"; \
	  HARBOR_ENV=$(HARBOR_ENV) HARBOR_MODEL=$(HARBOR_MODEL) \
	    $(CURDIR)/evals/dq_harbor/run_suite.sh oracle; \
	  HARBOR_ENV=$(HARBOR_ENV) HARBOR_MODEL=$(HARBOR_MODEL) \
	    DANQING_CLI_BIN=$(EVAL_CLI_BIN) \
	    $(CURDIR)/evals/dq_harbor/run_suite.sh dq_harbor.agent:DanmoWorkAgent

# Same suite for a comparison agent, e.g. make eval-harbor-compare HARBOR_COMPARE_AGENT=opencode
HARBOR_COMPARE_AGENT ?= opencode
eval-harbor-compare: eval-harbor-sync-tb2 eval-harbor-base
	@test -x "$(PODMAN_BIN)" || (echo "podman not found (tried $(PODMAN_BIN))" >&2; exit 1)
	@command -v harbor >/dev/null 2>&1 || (echo "harbor not found" >&2; exit 1)
	@test -n "$(HARBOR_MODEL)" || (echo "Set WORK_MODEL or HARBOR_MODEL" >&2; exit 1)
	chmod +x $(CURDIR)/evals/dq_harbor/run_suite.sh
	@SOCK="$$($(PODMAN_BIN) machine inspect --format '{{.ConnectionInfo.PodmanSocket.Path}}' 2>/dev/null || true)"; \
	  if [ -n "$$SOCK" ]; then export DOCKER_HOST="unix://$$SOCK"; fi; \
	  export PATH="$(dir $(PODMAN_BIN)):$$PATH"; \
	  HARBOR_ENV=$(HARBOR_ENV) HARBOR_MODEL=$(HARBOR_MODEL) \
	    PYTHONPATH=$(CURDIR)/evals \
	    $(CURDIR)/evals/dq_harbor/run_suite.sh $(HARBOR_COMPARE_AGENT)
