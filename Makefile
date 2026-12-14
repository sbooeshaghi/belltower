fmt:
	cargo fmt --all

check:
	cargo check --workspace --all-targets

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

test:
	cargo test --workspace

purity:
	cargo test -p bt-agent --test purity

boundary:
	bash scripts/check_crate_boundaries.sh

file-size:
	bash scripts/file_size_lint.sh

openapi:
	cargo run -p bt-server --example openapi > docs/api/openapi.yaml

openapi-check:
	set -e; tmp=$$(mktemp); trap 'rm -f "$$tmp"' EXIT; cargo run -p bt-server --example openapi > "$$tmp"; diff -u docs/api/openapi.yaml "$$tmp"

acceptance:
	bash scripts/acceptance.sh

acceptance-exports:
	cargo test -p bt-server tests::session_export_returns_legacy_bundle_jsonl_html_sharegpt_and_otlp -- --exact

PYTHON ?= $(or $(wildcard target/ui-preview/bin/python),python3)
PLAYWRIGHT_MODULE ?= $(wildcard $(CURDIR)/target/ui-preview/node_modules/playwright-core/index.mjs)

.PHONY: ui-preview ui-check-mac
ui-preview: UI_COMMAND = node deploy/desktop/preview-workspace.mjs $(PREVIEW_ARGS)
ui-check-mac: UI_COMMAND = sh deploy/desktop/test-navigation --dev
ui-check-mac: export BT_SERVER_BIN = $(CURDIR)/target/debug/bt-server
ui-check-mac: target/debug/bt-server
target/debug/bt-server:
	cargo build --locked -p bt-server

ui-preview ui-check-mac:
	@server="$${BT_SERVER_BIN:-}"; \
	if [ -z "$$server" ]; then \
	  for candidate in "$$HOME/Applications/Belltower.app/Contents/MacOS/bt-server" \
	    "/Applications/Belltower.app/Contents/MacOS/bt-server"; do \
	    if [ -x "$$candidate" ]; then server="$$candidate"; break; fi; \
	  done; \
	fi; \
	if [ -z "$$server" ]; then server=$$(command -v bt-server); fi; \
	if [ ! -x "$$server" ]; then echo 'Set BT_SERVER_BIN to a built or installed bt-server.' >&2; exit 1; fi; \
	env -i PATH="$$PATH" TMPDIR="$${TMPDIR:-/tmp}" DISPLAY="$$DISPLAY" XAUTHORITY="$${XAUTHORITY:-$$HOME/.Xauthority}" \
	  PYTHONDONTWRITEBYTECODE=1 BT_SERVER_BIN="$$server" \
	  PLAYWRIGHT_MODULE="$(PLAYWRIGHT_MODULE)" CHROME_EXECUTABLE="$$CHROME_EXECUTABLE" \
	  "$(PYTHON)" deploy/routed-host/with_account.py --desktop $(UI_COMMAND)
