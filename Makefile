BINARY := tacet
CARGO := cargo
WEB_DIR := web

.PHONY: all build web-install web-build web-test web-check check fmt fmt-check lint test desktop-dev desktop-build desktop-check clean

all: build

web-install:
	cd $(WEB_DIR) && npm ci

web-build:
	cd $(WEB_DIR) && npm run build

web-test:
	cd $(WEB_DIR) && npm test

web-check:
	cd $(WEB_DIR) && npm run check

build: web-build
	$(CARGO) build --release
	cp target/release/$(BINARY) $(BINARY)

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

lint: web-build
	$(CARGO) clippy --all-targets --locked -- -D warnings

test: web-build
	$(CARGO) test --locked

check: web-check fmt-check lint test

desktop-dev:
	cd desktop && ../web/node_modules/.bin/tauri dev

desktop-build:
	cd desktop && ../web/node_modules/.bin/tauri build $(if $(TAURI_SIGNING_PRIVATE_KEY),,--config '{"bundle":{"createUpdaterArtifacts":false}}')

desktop-check:
	$(CARGO) fmt --manifest-path desktop/src-tauri/Cargo.toml --check
	$(CARGO) clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings
	$(CARGO) test --manifest-path desktop/src-tauri/Cargo.toml --locked
	npm --prefix $(WEB_DIR) run build:desktop

clean:
	$(CARGO) clean
	$(CARGO) clean --manifest-path desktop/src-tauri/Cargo.toml
	rm -rf $(BINARY) dist/ desktop/dist/ web/dist/*
	mkdir -p web/dist && touch web/dist/.gitkeep
