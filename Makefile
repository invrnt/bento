.PHONY: lint clippy format tooling-install dev up watch down logs doctor seed test setup engine-build frontend-install desktop-install engine-test tooling-test frontend-test desktop-test relay-test desktop-build desktop-package desktop-make desktop-smoke desktop-verify desktop-release-artifacts two-devices two-people pre-commit-install pre-commit pre-push release-check release-dry-run

ENGINE := apps/engine

dev: up

up: setup
	docker compose up --build

watch: setup
	docker compose watch

down:
	docker compose down

logs:
	docker compose logs -f

setup: frontend-install
	bun scripts/setup/main.ts

doctor:
	bun scripts/doctor/main.ts

seed:
	bun scripts/seed/main.ts

test: engine-test frontend-test desktop-test relay-test tooling-test

tooling-install:
	npm ci --no-audit --no-fund
	@touch node_modules/.bento-tooling-stamp

node_modules/.bento-tooling-stamp: package-lock.json package.json
	npm ci --no-audit --no-fund
	@touch $@

lint: node_modules/.bento-tooling-stamp
	@set -e; \
	cargo fmt --manifest-path $(ENGINE)/Cargo.toml --all --check & p1=$$!; \
	npx --no-install biome ci . & p2=$$!; \
	rc=0; for p in $$p1 $$p2; do wait $$p || rc=1; done; exit $$rc

# Not part of `lint` until the engine is clippy-clean (docs/dev/ci.md).
clippy:
	cargo clippy --manifest-path $(ENGINE)/Cargo.toml --workspace --all-targets --locked -- -D warnings

format: node_modules/.bento-tooling-stamp
	cargo fmt --manifest-path $(ENGINE)/Cargo.toml --all
	npx --no-install biome check --write .

engine-build:
	cargo build --manifest-path $(ENGINE)/Cargo.toml --locked -p bento-cli --bins

frontend-install:
	npm --prefix apps/web ci

desktop-install:
	npm --prefix apps/desktop ci

engine-test:
	cargo test --manifest-path $(ENGINE)/Cargo.toml --workspace --locked

tooling-test:
	cd scripts/readme && bun install --frozen-lockfile
	cd scripts && bun test

frontend-test: frontend-install
	npm --prefix apps/web test

desktop-test: desktop-install
	npm --prefix apps/desktop test

relay-test:
	npm --prefix apps/relay ci
	npm --prefix apps/relay run typecheck
	npm --prefix apps/relay test

desktop-build: desktop-install frontend-install
	npm --prefix apps/desktop run build

desktop-package: desktop-install frontend-install
	npm --prefix apps/desktop run package

desktop-make: desktop-install frontend-install
	npm --prefix apps/desktop run make

desktop-smoke: desktop-package
	npm --prefix apps/desktop run smoke:packaged

desktop-verify:
	npm --prefix apps/desktop run verify:artifacts

desktop-release-artifacts: desktop-make
	npm --prefix apps/desktop run smoke:packaged
	npm --prefix apps/desktop run verify:artifacts
	npm --prefix apps/desktop run sbom
	npm --prefix apps/desktop run release:stage
	npm --prefix apps/desktop run checksums

two-devices: engine-build
	bun scripts/smoke/two_devices.ts

two-people: engine-build
	bun scripts/smoke/two_people.ts

# pre-commit is a standalone tool (https://pre-commit.com): install it with your package manager, pipx or brew.
pre-commit-install:
	pre-commit install --install-hooks

pre-commit:
	pre-commit run --all-files

pre-push: frontend-install
	pre-commit run --all-files --hook-stage pre-push

release-check:
	scripts/release/bento-release version check
	scripts/release/bento-release changelog check
	cd scripts/release && bun test

release-dry-run:
	scripts/release/bento-release build
