.PHONY: help build release test lint fmt fmt-check clippy check clean run dev docker collect report case-study install-hooks

CARGO  ?= cargo
BIN    := ./target/release/roi
LOGIN  ?= ducks

help:
	@echo "ROI - Return on Inference"
	@echo ""
	@echo "  make build        build the release binary"
	@echo "  make dev          debug build"
	@echo "  make test         run all tests"
	@echo "  make lint         everything CI runs: fmt check, clippy, tests"
	@echo "  make fmt          format"
	@echo "  make check        fast type check"
	@echo "  make clean        remove build artifacts"
	@echo ""
	@echo "  make collect LOGIN=<user>     collect activity (needs ROI_GITHUB_TOKEN)"
	@echo "  make report  LOGIN=<user>     write a Markdown report"
	@echo "  make case-study LOGIN=<user>  collect and export all formats"
	@echo ""
	@echo "  make docker       build the container image"
	@echo "  make install-hooks  pre-push hook running make lint"

build:
	$(CARGO) build --release

release: build

dev:
	$(CARGO) build

test:
	$(CARGO) test --workspace

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

check:
	$(CARGO) check --workspace --all-targets

# Everything CI runs, locally before pushing.
lint: fmt-check clippy test

clean:
	$(CARGO) clean

run: build
	$(BIN) --help

collect: build
	@test -n "$$ROI_GITHUB_TOKEN" || test -n "$$GITHUB_TOKEN" || \
		{ echo "set ROI_GITHUB_TOKEN (try: export ROI_GITHUB_TOKEN=\$$(gh auth token))"; exit 1; }
	$(BIN) collect $(LOGIN) --verbose

report: build
	$(BIN) report $(LOGIN) --format markdown

# Collect and export every format, as used for the case study.
case-study: build
	@test -n "$$ROI_GITHUB_TOKEN" || test -n "$$GITHUB_TOKEN" || \
		{ echo "set ROI_GITHUB_TOKEN"; exit 1; }
	@mkdir -p case-study
	$(BIN) collect $(LOGIN)
	$(BIN) report $(LOGIN) --format markdown -o case-study/$(LOGIN)-report.md
	$(BIN) report $(LOGIN) --format json     -o case-study/$(LOGIN)-report.json
	$(BIN) report $(LOGIN) --format csv      -o case-study/$(LOGIN)-report.csv
	@echo "wrote case-study/$(LOGIN)-report.{md,json,csv}"

docker:
	docker build -t roi:latest .

install-hooks:
	@mkdir -p .git/hooks
	@printf '#!/usr/bin/env bash\nset -e\nexec make lint\n' > .git/hooks/pre-push
	@chmod +x .git/hooks/pre-push
	@echo "installed pre-push hook -> make lint"
