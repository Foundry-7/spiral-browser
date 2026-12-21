#!/usr/bin/env bash
# ci-tier.sh — classify a diff for .github/workflows/ci.yml (M3-16).
#
# Reads a diff (base..head, merged at the merge-base) and prints
# key=value lines the workflow turns into step outputs:
#
#   tier=full|script|docs   docs = every file markdown/docs/tasks;
#                           script = no Rust/manifest change;
#                           full = anything else (unknown paths
#                           classify conservatively as full)
#   rust=true|false         crates/, tests/, benches/, manifests,
#                           rust-toolchain.toml changed
#   manifests=true|false    any Cargo.toml (root or member),
#                           Cargo.lock or deny.toml changed
#   windows_full=true|false platform-relevant paths for the
#                           test-windows job (sandbox/IPC/browser
#                           shell, or ci.yml itself)
#   linux_full=true|false   same for test-linux (also network/DNS)
#
# Usage:
#   scripts/ci-tier.sh <base> <head>   # appends to $GITHUB_OUTPUT if set
#   scripts/ci-tier.sh --self-test
#
# Unresolvable bases print the full defaults: fail toward more
# testing, never less.
set -euo pipefail

full_defaults() {
    printf 'tier=full\nrust=true\nmanifests=true\nwindows_full=true\nlinux_full=true\n'
}

# classify_files: file list on stdin -> key=value lines on stdout.
classify_files() {
    local rust=false manifests=false windows=false linux=false
    local docs=true scripts=false count=0
    local f
    while IFS= read -r f; do
        [ -z "$f" ] && continue
        count=$((count + 1))
        # Member manifests can change licences, features and bans
        # without moving Cargo.lock, so any Cargo.toml runs deny.
        case "$f" in
            Cargo.toml | */Cargo.toml) manifests=true ;;
        esac
        case "$f" in
            Cargo.toml | Cargo.lock | deny.toml)
                rust=true; manifests=true; docs=false ;;
            rust-toolchain.toml)
                rust=true; docs=false ;;
            crates/spiral-sandbox* | crates/spiral-ipc/* | crates/spiral-browser/*)
                rust=true; windows=true; linux=true; docs=false ;;
            crates/spiral-network/* | crates/spiral-net/*)
                rust=true; linux=true; docs=false ;;
            crates/* | tests/* | benches/*)
                rust=true; docs=false ;;
            .github/workflows/ci.yml)
                # A CI change must prove the cargo steps it edits,
                # so it runs the full Rust suite everywhere.
                rust=true; windows=true; linux=true; scripts=true; docs=false ;;
            scripts/* | bin/* | .github/* | agents/* | justfile)
                scripts=true; docs=false ;;
            *.md | docs/* | tasks/*)
                : # docs candidate; any other kind of file flips it
                ;;
            *)
                rust=true; docs=false ;; # unknown: conservative full
        esac
    done
    local tier
    if [ "$rust" = "true" ]; then
        tier=full
    elif [ "$docs" = "true" ] && [ "$count" -gt 0 ]; then
        tier=docs
    else
        tier=script
    fi
    printf 'tier=%s\nrust=%s\nmanifests=%s\nwindows_full=%s\nlinux_full=%s\n' \
        "$tier" "$rust" "$manifests" "$windows" "$linux"
}

classify_diff() {
    local base=$1 head=$2
    case "$base" in
        *[!0]* | "") : ;; # any non-zero char: a real ref, checked below
        *) full_defaults; return ;; # all-zero SHA (first push): full
    esac
    if ! git rev-parse --verify --quiet "$base^{commit}" >/dev/null \
        || ! git rev-parse --verify --quiet "$head^{commit}" >/dev/null; then
        full_defaults
        return
    fi
    local mb
    mb=$(git merge-base "$base" "$head")
    git diff --name-only "$mb" "$head" | classify_files
}

self_test() {
    local fails=0
    check() {
        local name=$1 expected=$2 input=$3
        local got
        got=$(printf '%s\n' "$input" | classify_files)
        if [ "$got" != "$expected" ]; then
            echo "FAIL $name" >&2
            diff <(printf '%s\n' "$expected") <(printf '%s\n' "$got") >&2 || true
            fails=$((fails + 1))
        else
            echo "ok $name"
        fi
    }
    check docs-only \
        $'tier=docs\nrust=false\nmanifests=false\nwindows_full=false\nlinux_full=false' \
        $'tasks/M3-99-x.md\ndocs/architecture.md\nREADME.md'
    check script-chore \
        $'tier=script\nrust=false\nmanifests=false\nwindows_full=false\nlinux_full=false' \
        $'AGENTS.md\nscripts/strata-context.sh\nagents/skills/spiral-orchestrate/SKILL.md\nbin/spiral-dispatch-local.sh\nagents/toolchain.toml'
    check sandbox-rust \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=true\nlinux_full=true' \
        'crates/spiral-sandbox/src/confinement/spawn.rs'
    check winlaunch-rust \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=true\nlinux_full=true' \
        'crates/spiral-sandbox-winlaunch/src/main.rs'
    check portable-rust \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=false\nlinux_full=false' \
        'crates/spiral-fmt/src/html.rs'
    check network-rust \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=false\nlinux_full=true' \
        'crates/spiral-network/src/lib.rs'
    check manifest \
        $'tier=full\nrust=true\nmanifests=true\nwindows_full=false\nlinux_full=false' \
        'Cargo.lock'
    check ci-yml \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=true\nlinux_full=true' \
        '.github/workflows/ci.yml'
    check member-manifest \
        $'tier=full\nrust=true\nmanifests=true\nwindows_full=false\nlinux_full=false' \
        'crates/spiral-fmt/Cargo.toml'
    check sandbox-manifest \
        $'tier=full\nrust=true\nmanifests=true\nwindows_full=true\nlinux_full=true' \
        'crates/spiral-sandbox/Cargo.toml'
    check mixed-docs-rust \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=false\nlinux_full=false' \
        $'docs/architecture.md\ncrates/spiral-core/src/lib.rs'
    check unknown-path \
        $'tier=full\nrust=true\nmanifests=false\nwindows_full=false\nlinux_full=false' \
        'newdir/code.rs'
    if [ "$fails" -ne 0 ]; then
        echo "ci-tier self-test: $fails failure(s)" >&2
        exit 1
    fi
    echo "ci-tier self-test: all pass"
}

case "${1:-}" in
    --self-test)
        self_test ;;
    "")
        echo "usage: $0 <base> <head> | --self-test" >&2
        exit 2 ;;
    *)
        out=$(classify_diff "$1" "${2:?head ref required}")
        printf '%s\n' "$out"
        if [ -n "${GITHUB_OUTPUT:-}" ]; then
            printf '%s\n' "$out" >>"$GITHUB_OUTPUT"
        fi
        ;;
esac
