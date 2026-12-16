# Spiral Browser — task gates. `just check` mirrors CI exactly.
# System tools first: agent bin/ folders can shadow git with a broken shim.

export PATH := "/usr/bin:/bin:/opt/homebrew/bin:" + env_var_or_default("PATH", "")

default: check

# The canonical gate: identical commands to .github/workflows/ci.yml.
check: fmt clippy test build wiring tool-coverage docs
	@echo "=== just check: ALL GREEN ==="

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --locked --workspace --all-targets -- -D warnings

test:
	cargo test --locked --workspace

build:
	cargo build --locked --workspace

# Mid-task iteration: one crate, optional test-name pattern.
test-fast crate pattern="":
	cargo test -p {{crate}} {{pattern}}

wiring:
	bash scripts/audit-orphan-exports.sh

tool-coverage:
	bash scripts/audit-orphan-exports.sh --tool-coverage

docs:
	bash scripts/audit-doc-drift.sh

doctor:
	bash scripts/doctor.sh

# Licence/advisory policy (CI `deny` job).
deny:
	@command -v cargo-deny >/dev/null 2>&1 || cargo install --locked cargo-deny --version 0.22.3 --root "$HOME/.cargo"
	cargo deny check
