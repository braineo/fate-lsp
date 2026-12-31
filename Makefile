.PHONY: all
all: format lint test

.PHONY: format
format:
	cargo fmt --all

.PHONY: lint
lint:
	cargo clippy --all-targets --all-features --fix --allow-dirty -- -D warnings
	typos

# Every test that needs no real language server.
.PHONY: test
test:
	./tests/run.sh

.PHONY: build
build:
	cargo build --release
