IMAGE ?= registry.resources.lan/adampisula/porterr
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

.PHONY: image push web dev test e2e board

image:
	docker build -t $(IMAGE):$(VERSION) -t $(IMAGE):latest .

# Raise the version in Cargo.toml first: a version that was pushed is never replaced.
push: image
	@if docker manifest inspect $(IMAGE):$(VERSION) >/dev/null 2>&1; then echo "$(VERSION) was already pushed. Raise the version in Cargo.toml."; exit 1; fi
	docker push $(IMAGE):$(VERSION)
	docker push $(IMAGE):latest

web:
	cd web && pnpm install --frozen-lockfile && pnpm build

dev: web
	cargo build
	trap 'kill 0' EXIT; PORTERR_DATA=./data PORTERR_LISTEN=127.0.0.1:8080 target/debug/porterr & cd web && pnpm dev

test:
	cargo test
	cd web && pnpm exec tsc --noEmit

e2e: web
	cargo build
	python3 tests/e2e.py

board:
	node design/build.mjs
