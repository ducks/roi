.PHONY: help build release test lint fmt fmt-check clippy check clean run dev docker collect report case-study install-hooks version-bump

# Version from today's date, incrementing for repeat releases in a day.
# Format YYYYMMDD.0.X, matching the other services pond-nix pins.
define get_next_version
$(shell \
	TODAY=$$(date +%Y%m%d); \
	LATEST=$$(git tag -l "v$$TODAY.*" 2>/dev/null | sort -V | tail -1); \
	if [ -z "$$LATEST" ]; then \
		echo "$$TODAY.0.0"; \
	else \
		PATCH=$$(echo "$$LATEST" | sed 's/.*\.0\.\([0-9]*\)/\1/'); \
		echo "$$TODAY.0.$$((PATCH + 1))"; \
	fi \
)
endef

VERSION := $(get_next_version)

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
	@echo ""
	@echo "Next release version will be: $(VERSION)"

build:
	$(CARGO) build --release

# Tag and push. CI builds the Linux binary and cuts the release, so this
# only needs a clean tree, a passing lint and a pushed tag. Lint runs
# first so a broken build is never tagged.
release: lint
	@echo "Releasing v$(VERSION)..."
	@git diff --quiet || { echo "working tree dirty; commit first"; exit 1; }
	@sed -i 's/^version = ".*"/version = "$(VERSION)"/' Cargo.toml
	@$(CARGO) update -w --offline >/dev/null 2>&1 || true
	@git add Cargo.toml Cargo.lock
	@git commit -q -m "Release v$(VERSION)"
	@git tag -a v$(VERSION) -m "Release v$(VERSION)"
	@git push origin main
	@git push origin v$(VERSION)
	@echo ""
	@echo "Tagged v$(VERSION). CI is building roi.tar.gz now."
	@echo "Once it lands, pin it in pond-nix:"
	@echo "  ./scripts/update-service.sh roi ducks/roi"

build-only: build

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
