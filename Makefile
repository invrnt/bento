.PHONY: lint format tooling-install dev up watch down logs doctor seed test setup backend-install frontend-install desktop-install backend-test frontend-test desktop-test desktop-build desktop-package desktop-make desktop-smoke desktop-verify desktop-release-artifacts smoke e2e two-devices two-people pre-commit-install pre-commit pre-push release-check release-dry-run

dev: up

up: setup
	docker compose up --build

watch: setup
	docker compose watch

down:
	docker compose down

logs:
	docker compose logs -f

setup: backend-install frontend-install
	uv run --project apps/api python scripts/setup/main.py

doctor:
	uv run --project apps/api python scripts/doctor/main.py

seed: backend-install
	uv run --project apps/api python scripts/seed/main.py

test: backend-test frontend-test desktop-test

tooling-install:
	npm ci --no-audit --no-fund
	@touch node_modules/.bento-tooling-stamp

apps/api/.venv/.bento-dev-stamp: apps/api/uv.lock apps/api/pyproject.toml
	uv sync --project apps/api --extra dev --inexact
	@touch $@

node_modules/.bento-tooling-stamp: package-lock.json package.json
	npm ci --no-audit --no-fund
	@touch $@

lint: apps/api/.venv/.bento-dev-stamp node_modules/.bento-tooling-stamp
	@set -e; \
	uv run --project apps/api ruff check . & p1=$$!; \
	uv run --project apps/api ruff format --check . & p2=$$!; \
	(cd apps/api && uv run lint-imports) & p3=$$!; \
	npx --no-install biome ci . & p4=$$!; \
	rc=0; for p in $$p1 $$p2 $$p3 $$p4; do wait $$p || rc=1; done; exit $$rc

format: apps/api/.venv/.bento-dev-stamp node_modules/.bento-tooling-stamp
	uv run --project apps/api ruff check --fix .
	uv run --project apps/api ruff format .
	npx --no-install biome check --write .

backend-install:
	uv sync --project apps/api --extra dev
	@touch apps/api/.venv/.bento-dev-stamp

frontend-install:
	npm --prefix apps/web ci

desktop-install:
	npm --prefix apps/desktop ci

backend-test: apps/api/.venv/.bento-dev-stamp
	@N=$${BENTO_PYTEST_WORKERS:-$$(( $$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4) / 2 ))}; \
	[ "$$N" -gt 8 ] && N=8; [ "$$N" -lt 2 ] && N=2; \
	cd apps/api && uv run pytest -n "$$N" --dist worksteal

frontend-test: frontend-install
	npm --prefix apps/web test

desktop-test: desktop-install
	npm --prefix apps/desktop test

desktop-build: desktop-install frontend-install
	npm --prefix apps/desktop run build

desktop-package: desktop-install frontend-install backend-install
	npm --prefix apps/desktop run package

desktop-make: desktop-install frontend-install backend-install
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

smoke: backend-install
	cd apps/api && uv run pytest tests/smoke

e2e: backend-install
	cd apps/api && uv run pytest -m e2e

two-devices: backend-install
	uv run --project apps/api python scripts/smoke/two_devices.py

two-people: backend-install
	uv run --project apps/api python scripts/smoke/two_people.py

pre-commit-install: backend-install
	uv run --project apps/api pre-commit install --install-hooks

pre-commit: backend-install
	uv run --project apps/api pre-commit run --all-files

pre-push: backend-install frontend-install
	uv run --project apps/api pre-commit run --all-files --hook-stage pre-push

release-check:
	scripts/release/bento-release version check
	scripts/release/bento-release changelog check
	cd scripts/release/tests && python3 -m unittest -q

release-dry-run:
	scripts/release/bento-release build
