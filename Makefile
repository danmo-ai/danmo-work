APP_NAME := danmo-work
RUST_DIR := $(CURDIR)/server-rust
NATIVE_DIR := $(CURDIR)/native
OUT_DIR := $(CURDIR)/out
RUST_SERVER_BIN := $(RUST_DIR)/target/debug/danmo-work-server
RUST_SERVER_RELEASE_BIN := $(RUST_DIR)/target/release/danmo-work-server
NATIVE_BIN := $(NATIVE_DIR)/target/debug/danmo-work-native
RUST_SERVER_OUT = $(OUT_DIR)/server/danmo-work-server
RELEASE_VERSION ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
CARGO ?= cargo
RUST_TOOLCHAIN ?= +1.100.1
CARGO_RUST := $(CARGO) $(RUST_TOOLCHAIN)

export DQ_APP_NAME := $(APP_NAME)

.PHONY: help dev dev-server stop \
	test test-server test-native \
	fmt clippy check \
	build build-server build-server-release build-native \
	clean clean-cargo \
	build-env-tar build-env-tar-desktop fetch-ripgrep fetch-codegraph icons \
	pack-native-macos pack-native-linux pack-native-windows \
	set-release-secrets

help:
	@echo "Danmo Work — Rust stack"
	@echo ""
	@echo "Dev:"
	@echo "  dev           Rust backend + native Rust UI (danmo-ui, SSE + composer)"
	@echo "  dev-server    Rust backend only (:7801, server-rust + embedded agent)"
	@echo "  stop          Stop all dev processes"
	@echo ""
	@echo "Check:     fmt | clippy | test | check"
	@echo "Test:      test | test-server | test-native"
	@echo "Build:     build | build-server | build-server-release | build-native | clean | clean-cargo"
	@echo "Release:   pack-native-macos | pack-native-linux | pack-native-windows   (Rust native shell + Rust backend)"
	@echo "Other:     build-env-tar | build-env-tar-desktop | fetch-ripgrep | fetch-codegraph | icons | set-release-secrets"

# Dev stack: Rust backend + native Rust UI.
dev:
	@chmod +x scripts/*.sh
	@./scripts/start_native.sh

# Rust backend only (server-rust + embedded danmo-agent).
dev-server:
	@chmod +x scripts/*.sh
	@./scripts/start_rust_backend.sh

stop:
	@chmod +x scripts/*.sh
	@./scripts/stop.sh

# Default test target: Rust server + native UI tests.
test: test-server test-native

test-server:
	@echo "==> cargo test server-rust"
	@cd $(RUST_DIR) && $(CARGO_RUST) test --all-targets --offline

test-native:
	@echo "==> cargo test native"
	@cd $(NATIVE_DIR) && $(CARGO_RUST) test --all-targets --offline

fmt:
	@cd $(RUST_DIR) && $(CARGO_RUST) fmt --all -- --check
	@cd $(NATIVE_DIR) && $(CARGO_RUST) fmt --all -- --check

clippy:
	@cd $(RUST_DIR) && $(CARGO_RUST) clippy --all-targets --offline -- -D warnings
	@cd $(RUST_DIR) && $(CARGO_RUST) clippy --all-targets --offline --features sandbox_linux_check,sandbox_windows_check -- -D warnings
	@cd $(NATIVE_DIR) && $(CARGO_RUST) clippy --all-targets --offline -- -D warnings

check: fmt clippy test

# Default build: Rust server + native shell (debug).
build: build-server build-native

build-server:
	@echo "==> cargo build server-rust (debug)"
	@cd $(RUST_DIR) && $(CARGO_RUST) build --offline
	@mkdir -p $(OUT_DIR)/server
	@cp -f $(RUST_SERVER_BIN) $(RUST_SERVER_OUT)
	@echo "==> Rust backend: $(RUST_SERVER_OUT)"

build-server-release:
	@echo "==> cargo build server-rust (release)"
	@cd $(RUST_DIR) && CARGO_TARGET_DIR="$(RUST_DIR)/target" $(CARGO_RUST) build --release --offline
	@mkdir -p $(OUT_DIR)/server
	@cp -f $(RUST_SERVER_RELEASE_BIN) $(RUST_SERVER_OUT)
	@echo "==> Rust backend (release): $(RUST_SERVER_OUT)"

build-native:
	@echo "==> cargo build native (debug)"
	@cd $(NATIVE_DIR) && $(CARGO_RUST) build --offline

clean:
	rm -rf $(OUT_DIR)

clean-cargo:
	cd $(RUST_DIR) && $(CARGO_RUST) clean
	cd $(NATIVE_DIR) && $(CARGO_RUST) clean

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

# Fetch the CodeGraph CLI archive used by the market connector (~/.danmo-work/bin/).
fetch-codegraph:
	@chmod +x scripts/*.sh
	@./scripts/fetch_codegraph.sh

# Slice scripts/icon_master.png into native/packaging/icons (macOS also writes .icns).
icons:
	@python3 scripts/icons.py