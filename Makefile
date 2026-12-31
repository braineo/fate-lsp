.PHONY: all
all: format lint test

.PHONY: format
format:
	cargo fmt --all

.PHONY: lint
lint:
	# --allow-no-vcs: cargo does not recognise this repository (SHA-256 objects).
	cargo clippy --all-targets --all-features --fix --allow-dirty --allow-no-vcs -- -D warnings
	typos

# Every test that needs no real language server.
.PHONY: test
test:
	./tests/run.sh

.PHONY: build
build:
	cargo build --release
