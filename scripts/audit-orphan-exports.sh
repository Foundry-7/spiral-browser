#!/usr/bin/env bash
#
# scripts/audit-orphan-exports.sh
#
# Detect "orphan" public symbols in the workspace: `pub` items
# that nothing references. A symbol that nobody references is a
# wiring gap — the item is built but never used, which usually
# means the feature it backs is not actually wired into a real
# surface.
#
# Borrowed from the Zeus repo's
# `scripts/audit-orphan-exports.mjs` pattern (2026-06-16,
# full Tier 1+2+3 restructure).
#
# Usage:
#   ./scripts/audit-orphan-exports.sh              # default gate (all crates)
#   ./scripts/audit-orphan-exports.sh <crate>      # default gate, one crate
#   ./scripts/audit-orphan-exports.sh --strict     # outside-home-crate gate
#   ./scripts/audit-orphan-exports.sh --strict <crate>
#   ./scripts/audit-orphan-exports.sh --self-test  # fixture self-test
#   ./scripts/audit-orphan-exports.sh --tool-coverage
#
# Candidates (both gates): every top-level `pub` item in every
# `crates/<crate>/src/**/*.rs` module file — not only `lib.rs`,
# and not only capitalised names, so a lowercase `pub fn` in a
# module file is checked exactly like a `pub struct`:
#   - `pub fn|struct|enum|trait|type|const|static NAME`
#     (including `pub async fn`), any letter case;
#   - `pub use ...::NAME` re-exports, including
#     `pub use foo::{A, B};` and multi-line `pub use foo::{`
#     blocks, taking the alias after `as` where present.
# Excluded, deliberately:
#   - `pub mod NAME` (a module is a namespace, not a value-level
#     symbol; its items are candidates in their own files);
#   - `pub(crate)` / `pub(super)` / `pub(self)` (not public
#     outside the crate, so no outside consumer is owed);
#   - indented items (impl and trait methods, struct fields,
#     items inside `#[cfg(test)]` modules): methods and fields
#     are reached through their type, and a word search on a
#     method name such as `new` would be meaningless.
#
# Consumer definition — default gate: a candidate is wired when
# its name occurs, as a whole word, on any line of any `.rs`
# file in the workspace (`crates/**` plus the `tests/**`
# harness crates) that is not itself a declaration or
# re-export line for that name in its home crate. Same-crate
# internal modules, the home crate's own `tests/`,
# `examples/`, `benches/` and binaries, other crates, and the
# harness crates all count. The default gate therefore fails
# on dead `pub` surface: items referenced nowhere else.
#
# Consumer definition — `--strict` gate: a candidate is wired
# only when its name occurs in a `.rs` file outside its home
# crate directory. A symbol named only by its home crate's own
# tests (a surface test) is wired for the default gate but is
# an orphan here. `--strict` is an opt-in report of that
# backlog (consolidation of the surface-test-only crates is
# tracked in tasks/M2-01); it is not part of `just check`.
#
# Baseline: a short explicit list below names known dead items
# (unwired stubs and caps not yet enforced). Baselined orphans
# are printed as KNOWN and do not fail the default gate; a
# stale baseline entry (symbol wired or gone) fails the gate
# so the list cannot silently rot. New dead items always fail.
#
# Output format (per crate, then a summary line):
#   <crate>          OK (N symbols, all wired)
#   <crate>          OK* (N symbols; K baselined-known)
#                      KNOWN (baselined, see script header):
#                      - SymbolName
#   <crate>          ORPHANS (K / N):
#                      - SymbolName
#   <crate>          (no candidates) OK
#   <crate>          (no lib.rs; skipped)
#
#   OK: 0 orphan exports across M crate(s) audited (P with public symbols).
#   FAIL: K orphan export(s) across M crate(s):
#     - <crate>
#     - <crate>
#
# Exit code:
#   0  no orphans (caller may claim "wired")
#   1  one or more orphans found (treat as build break per
#      AGENTS.md §6), a stale baseline entry, or a failed
#      --self-test assertion
#   2  usage error (bad flags, bad crate name, missing tool)
#
# Implementation notes:
#   - Written for portability across macOS bash 3.2
#     (no `mapfile`, no associative arrays): candidate records
#     are streamed through `sort`/`uniq` and counted with awk.
#   - Uses `find` + `grep -w` unconditionally. Whole-word
#     matching overstates wiring when two symbols share a name
#     or a name appears in a doc comment; the goal is to flag
#     dead surface, not to be a perfect static analyser.
#   - `--self-test` builds a throwaway fixture workspace under
#     the repo root (removed on exit; nothing is compiled —
#     the audit is textual) with a known lowercase orphan, a
#     known unwired private-module item, a surface-test-only
#     symbol, a symbol wired by a second fixture crate, and a
#     third fixture crate (`spiral-fmt`) whose wired
#     `MAX_NESTING_DEPTH` is still named in `BASELINE`, then
#     asserts the default and strict gates flag exactly the
#     expected sets and that the default all-crates run reports
#     that baseline entry as stale. It re-invokes this script
#     with SPIRAL_AUDIT_ROOT pointed at the fixture.
#   - SPIRAL_AUDIT_ROOT overrides the audited tree root; it
#     exists for --self-test and is not a public interface.

set -e

# -- baseline of known dead items ----------------------------------------
# Entries are "<crate>:<symbol>". Each must still be a dead
# candidate at audit time, or the default gate fails stale.
#   spiral-fmt:MAX_NESTING_DEPTH — documented tree-builder cap
#     (crates/spiral-fmt/src/html/mod.rs) not yet referenced by
#     the parser; wire it up or retire it with the parser work.
#   spiral-vortex:Completion — statement-completion enum in
#     vm/interpreter.rs; the interpreter propagates via
#     VortexResult today, so the enum is unreferenced.
#   (M2-04 retired the create_document_object /
#   create_window_object entries: the dom_bindings constructors
#   are implemented and exercised by crate tests now.)
BASELINE="spiral-fmt:MAX_NESTING_DEPTH
spiral-vortex:Completion"

is_baselined() {
    # $1 = crate, $2 = symbol; returns 0 when listed.
    local entry
    while IFS= read -r entry; do
        [[ -z "$entry" ]] && continue
        if [[ "$entry" == "$1:$2" ]]; then
            return 0
        fi
    done <<< "$BASELINE"
    return 1
}

# -- candidate extraction -------------------------------------------------
# Prints one candidate name per declaration/re-export record
# (duplicates kept: the caller counts them as declaration
# lines). Input files are every .rs file under the crate's src/.
extract_candidates() {
    find "$crates_dir/$1/src" -name '*.rs' 2>/dev/null | sort | while IFS= read -r f; do
        awk '
            function trim(s) {
                sub(/^[[:space:]]+/, "", s)
                sub(/[[:space:]]+$/, "", s)
                return s
            }
            function emit_chunk(chunk,    n, t, m, seg, name) {
                chunk = trim(chunk)
                sub(/[,;]+$/, "", chunk)
                chunk = trim(chunk)
                if (chunk == "") return
                n = split(chunk, t, /[[:space:]]+/)
                # Last token wins: takes the `as` alias in
                # `foo::Bar as Baz`, else the final path segment.
                name = t[n]
                m = split(name, seg, "::")
                name = seg[m]
                sub(/[^A-Za-z0-9_].*$/, "", name)
                if (name ~ /^[A-Za-z_][A-Za-z0-9_]*$/ \
                        && name != "self" && name != "super" && name != "crate") {
                    print name
                }
            }
            function emit_chunks(text,    n, parts, i) {
                n = split(text, parts, ",")
                for (i = 1; i <= n; i++) {
                    emit_chunk(parts[i])
                }
            }
            FNR == 1 { in_block = 0 }
            in_block {
                if ($0 ~ /^[[:space:]]*\};?[[:space:]]*$/) {
                    in_block = 0
                    next
                }
                emit_chunks($0)
                if (index($0, "}")) in_block = 0
                next
            }
            /^pub[[:space:]]+use[[:space:]]/ {
                brace = index($0, "{")
                close_pos = index($0, "}")
                if (brace > 0 && close_pos > brace) {
                    emit_chunks(substr($0, brace + 1, close_pos - brace - 1))
                } else if (brace > 0) {
                    in_block = 1
                    emit_chunks(substr($0, brace + 1))
                } else {
                    line = $0
                    sub(/^pub[[:space:]]+use[[:space:]]+/, "", line)
                    emit_chunk(line)
                }
                next
            }
            /^pub[[:space:]]+(async[[:space:]]+)?(fn|struct|enum|trait|type|const|static)[[:space:]]+[A-Za-z_]/ {
                line = $0
                sub(/^pub[[:space:]]+(async[[:space:]]+)?(fn|struct|enum|trait|type|const|static)[[:space:]]+/, "", line)
                sub(/[^A-Za-z0-9_].*$/, "", line)
                if (line ~ /^[A-Za-z_][A-Za-z0-9_]*$/) print line
                next
            }
        ' "$f"
    done
}

# -- self-test ------------------------------------------------------------
run_self_test() {
    local fixture out default_rc strict_rc default_orphans strict_orphans default_out strict_out
    fixture=$(mktemp -d "$repo_root/.audit-self-test.XXXXXX") || {
        echo "error: --self-test: cannot create fixture directory" >&2
        return 2
    }
    trap 'rm -rf "$fixture"' EXIT INT TERM

    mkdir -p "$fixture/crates/fixture-lib/src" \
             "$fixture/crates/fixture-lib/tests" \
             "$fixture/crates/fixture-consumer/src" \
             "$fixture/crates/spiral-fmt/src"

    printf '[workspace]\nmembers = ["crates/fixture-lib", "crates/fixture-consumer", "crates/spiral-fmt"]\n' \
        > "$fixture/Cargo.toml"
    printf '[package]\nname = "fixture-lib"\nversion = "0.0.0"\nedition = "2021"\n' \
        > "$fixture/crates/fixture-lib/Cargo.toml"
    printf '[package]\nname = "fixture-consumer"\nversion = "0.0.0"\nedition = "2021"\n' \
        > "$fixture/crates/fixture-consumer/Cargo.toml"
    printf '[package]\nname = "spiral-fmt"\nversion = "0.0.0"\nedition = "2021"\n' \
        > "$fixture/crates/spiral-fmt/Cargo.toml"

    cat > "$fixture/crates/fixture-lib/src/lib.rs" <<'EOF'
mod private;
pub mod inner;
pub use inner::{WiredType, orphan_fn, surface_only_fn};
EOF
    cat > "$fixture/crates/fixture-lib/src/inner.rs" <<'EOF'
pub struct WiredType;
pub fn orphan_fn() {}
pub fn surface_only_fn() {}
EOF
    cat > "$fixture/crates/fixture-lib/src/private.rs" <<'EOF'
pub fn unreexported_dead_fn() {}
EOF
    cat > "$fixture/crates/fixture-lib/tests/surface.rs" <<'EOF'
#[test]
fn surface() {
    fixture_lib::surface_only_fn();
}
EOF
    cat > "$fixture/crates/fixture-consumer/src/lib.rs" <<'EOF'
use fixture_lib::WiredType;

fn make() -> Option<WiredType> {
    None
}

fn depth_cap() -> usize {
    spiral_fmt::MAX_NESTING_DEPTH
}
EOF
    # `MAX_NESTING_DEPTH` is wired (referenced by the consumer
    # crate) but still named in `BASELINE`, so its entry must be
    # reported stale by the default all-crates run.
    cat > "$fixture/crates/spiral-fmt/src/lib.rs" <<'EOF'
pub const MAX_NESTING_DEPTH: usize = 128;
EOF

    out=$(SPIRAL_AUDIT_ROOT="$fixture" bash "$repo_root/scripts/audit-orphan-exports.sh" 2>&1) && default_rc=0 || default_rc=$?
    default_out="$out"
    default_orphans=$(printf '%s\n' "$out" | sed -n 's/^      - //p' | sort)

    out=$(SPIRAL_AUDIT_ROOT="$fixture" bash "$repo_root/scripts/audit-orphan-exports.sh" --strict 2>&1) && strict_rc=0 || strict_rc=$?
    strict_out="$out"
    strict_orphans=$(printf '%s\n' "$out" | sed -n 's/^      - //p' | sort)

    rm -rf "$fixture"
    trap - EXIT INT TERM

    local failures=0
    # Expected: the default gate flags exactly the lowercase
    # orphan (module file, re-exported) and the unwired
    # private-module item. The surface-test-only symbol and the
    # consumer-wired symbol must not appear.
    if [[ "$default_rc" -ne 1 || "$default_orphans" != "orphan_fn
unreexported_dead_fn" ]]; then
        echo "FAIL: --self-test: default gate on fixture (rc=$default_rc):"
        printf '  expected orphans: orphan_fn, unreexported_dead_fn\n'
        printf '  actual orphans:   %s\n' "$(printf '%s' "$default_orphans" | tr '\n' ' ')"
        printf '%s\n' "$default_out" | sed 's/^/  | /'
        failures=1
    else
        echo "OK: --self-test: default gate flags exactly the fixture orphans"
    fi
    # Expected: --strict additionally flags the surface-test-only
    # symbol; the symbol wired by the consumer crate stays wired.
    if [[ "$strict_rc" -ne 1 || "$strict_orphans" != "orphan_fn
surface_only_fn
unreexported_dead_fn" ]]; then
        echo "FAIL: --self-test: --strict gate on fixture (rc=$strict_rc):"
        printf '  expected orphans: orphan_fn, surface_only_fn, unreexported_dead_fn\n'
        printf '  actual orphans:   %s\n' "$(printf '%s' "$strict_orphans" | tr '\n' ' ')"
        printf '%s\n' "$strict_out" | sed 's/^/  | /'
        failures=1
    else
        echo "OK: --self-test: --strict flags the surface-test-only symbol too"
    fi
    # Expected: the wired `MAX_NESTING_DEPTH` still sits in
    # `BASELINE`, so the default all-crates run must report
    # `spiral-fmt:MAX_NESTING_DEPTH` as a stale baseline entry.
    # This is the run `just check` and CI perform; without a
    # membership test that handles the newline-separated crate
    # list, the entry is skipped silently and this fails.
    if ! printf '%s\n' "$default_out" | grep -Fq '  - spiral-fmt:MAX_NESTING_DEPTH'; then
        echo "FAIL: --self-test: default gate did not report the stale baseline entry:"
        printf '  expected line:   - spiral-fmt:MAX_NESTING_DEPTH\n'
        printf '%s\n' "$default_out" | sed 's/^/  | /'
        failures=1
    else
        echo "OK: --self-test: stale baseline entry reported in the all-crates run"
    fi
    return $failures
}

# -- locate repo root (needed by --self-test before arg parsing) ----------

if [[ -n "${SPIRAL_AUDIT_ROOT:-}" ]]; then
    repo_root="$SPIRAL_AUDIT_ROOT"
else
    repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fi
if [[ ! -f "$repo_root/Cargo.toml" ]]; then
    echo "error: cannot find workspace Cargo.toml above $repo_root" >&2
    exit 2
fi
cd "$repo_root"

# -- arg parsing ----------------------------------------------------------

mode="default"
crate_arg=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --tool-coverage|--strict|--self-test)
            if [[ "$mode" != "default" ]]; then
                echo "error: $1 conflicts with an earlier mode flag" >&2
                exit 2
            fi
            mode="${1#--}"
            ;;
        --*)
            echo "error: unknown flag '$1'" >&2
            echo "usage: $0 [--strict] [--self-test] [--tool-coverage] [crate-name]" >&2
            exit 2
            ;;
        *)
            if [[ -n "$crate_arg" ]]; then
                echo "usage: $0 [--strict] [--self-test] [--tool-coverage] [crate-name]" >&2
                exit 2
            fi
            crate_arg="$1"
            ;;
    esac
    shift
done

if [[ "$mode" == "self-test" || "$mode" == "tool-coverage" ]]; then
    if [[ -n "$crate_arg" ]]; then
        echo "error: --$mode takes no crate argument" >&2
        exit 2
    fi
fi

# -- self-test ------------------------------------------------------------

if [[ "$mode" == "self-test" ]]; then
    run_self_test
    exit $?
fi

crates_dir="crates"

# Consumer corpus: every .rs file in the workspace that exists.
# `spikes/` is included as a consumer only (candidate extraction
# stays under `crates/`): the standalone spike crates use the
# production APIs they were split from, and those references count
# as wiring, while the spike crates themselves remain outside the
# gate.
corpus_dirs=""
for d in crates tests; do
    if [[ -d "$d" ]]; then
        corpus_dirs="$corpus_dirs $d"
    fi
done
for d in spikes/*/src spikes/*/tests spikes/*/examples; do
    if [[ -d "$d" ]]; then
        corpus_dirs="$corpus_dirs $d"
    fi
done

# -- list of crates to audit ---------------------------------------------

# Top-level workspace crates plus nested workspace members (for
# example `crates/spiral-agent/advisory-core`); crate keys are the
# path below `crates/`.
all_crates=$(find "$crates_dir" -name Cargo.toml -not -path '*/target/*' | sort | while IFS= read -r manifest; do
    rel="${manifest#$crates_dir/}"
    echo "${rel%/Cargo.toml}"
done)

if [[ -z "$all_crates" ]]; then
    echo "error: no crates found under $crates_dir" >&2
    exit 2
fi

if [[ -n "$crate_arg" ]]; then
    target="$crate_arg"
    if [[ ! -d "$crates_dir/$target" ]]; then
        echo "error: crate '$target' not found in $crates_dir" >&2
        exit 2
    fi
    crates="$target"
else
    crates="$all_crates"
fi

# -- tool-coverage check --------------------------------------------------

if [[ "$mode" == "tool-coverage" ]]; then
    # Post-consolidation: every scripts/ tool must be named in the live
    # SSOT (AGENTS.md / STATE.md / PLAN.md). The June .spiral/rules/ and
    # bin/ trees are archived; do not point this there.
    _scripts_dir="$repo_root/scripts"
    _ssot_files="$repo_root/AGENTS.md $repo_root/STATE.md $repo_root/PLAN.md"
    _missing=0
    _missing_list=""

    _check_tool() {
        _tpath="$1"
        _tname=$(basename "$_tpath" .sh)
        if [[ "$_tname" == "README" ]]; then return 0; fi
        if ! grep -Fl "$_tname" "$repo_root/AGENTS.md" "$repo_root/STATE.md" "$repo_root/PLAN.md" >/dev/null 2>&1; then
            _missing_list="$_missing_list
  - $_tpath (not referenced in AGENTS.md, STATE.md, or PLAN.md)"
            _missing=1
        fi
    }

    for tf in "$_scripts_dir"/*; do
        [[ -f "$tf" ]] || continue
        _check_tool "$tf"
    done

    if [[ $_missing -eq 1 ]]; then
        echo "FAIL: tool-coverage: the following scripts are not referenced in the live SSOT:"
        printf '%s\n' "$_missing_list" | sed '/^$/d'
        exit 1
    fi
    echo "OK: tool-coverage — every scripts/ tool is referenced in AGENTS.md, STATE.md, or PLAN.md."
    exit 0
fi

# -- per-crate audit ------------------------------------------------------

total_orphans=0
failed_crates=""
ok_crates=0
strict_only_total=0
baseline_seen=""

for crate in $crates; do
    lib_rs="$crates_dir/$crate/src/lib.rs"
    if [[ ! -f "$lib_rs" ]]; then
        # No lib.rs (binary crate); skip with a note.
        printf "  %-22s (no lib.rs; skipped)\n" "$crate"
        continue
    fi

    # Candidate records: one line per declaration/re-export.
    records=$(extract_candidates "$crate")
    if [[ -z "$records" ]]; then
        printf "  %-22s (no candidates) OK\n" "$crate"
        continue
    fi
    symbols=$(printf '%s\n' "$records" | sort -u)
    n_symbols=$(printf '%s\n' "$symbols" | wc -l | tr -d ' ')

    orphans=""
    known=""
    while IFS= read -r sym; do
        [[ -z "$sym" ]] && continue
        decl_lines=$(printf '%s\n' "$records" | awk -v s="$sym" '$0 == s {c++} END {print c + 0}')

        # Whole-word hits across the corpus. `total` counts every
        # matching line including declaration lines; `home` counts
        # those inside this crate's directory.
        hits=$(grep -rnw --include='*.rs' -e "$sym" $corpus_dirs 2>/dev/null || true)
        if [[ -z "$hits" ]]; then
            total_hits=0
            home_hits=0
        else
            total_hits=$(printf '%s\n' "$hits" | wc -l | tr -d ' ')
            home_hits=$(printf '%s\n' "$hits" | grep -c "^crates/$crate/" || true)
        fi
        strict_hits=$((total_hits - home_hits))

        if [[ "$mode" == "strict" ]]; then
            wired=$([[ $strict_hits -gt 0 ]] && echo 1 || echo 0)
        else
            wired=$([[ $total_hits -gt $decl_lines ]] && echo 1 || echo 0)
            if [[ $wired -eq 1 && $strict_hits -eq 0 ]]; then
                strict_only_total=$((strict_only_total + 1))
            fi
        fi

        if [[ $wired -eq 0 ]]; then
            if [[ "$mode" != "strict" ]] && is_baselined "$crate" "$sym"; then
                baseline_seen="$baseline_seen $crate:$sym"
                if [[ -z "$known" ]]; then
                    known="$sym"
                else
                    known="$known
$sym"
                fi
            else
                if [[ -z "$orphans" ]]; then
                    orphans="$sym"
                else
                    orphans="$orphans
$sym"
                fi
            fi
        fi
    done <<< "$symbols"

    if [[ -n "$known" ]]; then
        n_known=$(printf '%s\n' "$known" | wc -l | tr -d ' ')
        if [[ -z "$orphans" ]]; then
            printf "  %-22s OK* (%s symbols; %s baselined-known)\n" "$crate" "$n_symbols" "$n_known"
            ok_crates=$((ok_crates + 1))
        else
            n_orphans=$(printf '%s\n' "$orphans" | wc -l | tr -d ' ')
            printf "  %-22s ORPHANS (%s / %s; %s baselined-known):\n" "$crate" "$n_orphans" "$n_symbols" "$n_known"
        fi
        printf "      KNOWN (baselined, see script header):\n"
        while IFS= read -r o; do
            [[ -n "$o" ]] && printf "      - %s\n" "$o"
        done <<< "$known"
    fi

    if [[ -z "$orphans" ]]; then
        if [[ -z "$known" ]]; then
            printf "  %-22s OK (%s symbols, all wired)\n" "$crate" "$n_symbols"
            ok_crates=$((ok_crates + 1))
        fi
    else
        n_orphans=$(printf '%s\n' "$orphans" | wc -l | tr -d ' ')
        if [[ -z "$known" ]]; then
            printf "  %-22s ORPHANS (%s / %s):\n" "$crate" "$n_orphans" "$n_symbols"
        fi
        while IFS= read -r o; do
            [[ -n "$o" ]] && printf "      - %s\n" "$o"
        done <<< "$orphans"
        total_orphans=$((total_orphans + n_orphans))
        failed_crates="$failed_crates
$crate"
    fi
done

# -- stale baseline check (default gate only) -----------------------------

stale_baseline=""
if [[ "$mode" != "strict" ]]; then
    while IFS= read -r entry; do
        [[ -z "$entry" ]] && continue
        entry_crate="${entry%%:*}"
        # Only crates actually audited can make an entry stale.
        # `$crates` is newline-separated in the all-crates run,
        # so membership must be tested by iteration and string
        # comparison, not by a space-delimited pattern.
        audited=0
        for audited_crate in $crates; do
            if [[ "$audited_crate" == "$entry_crate" ]]; then
                audited=1
                break
            fi
        done
        [[ $audited -eq 1 ]] || continue
        seen=0
        for seen_entry in $baseline_seen; do
            if [[ "$seen_entry" == "$entry" ]]; then
                seen=1
                break
            fi
        done
        if [[ $seen -eq 0 ]]; then
            stale_baseline="$stale_baseline
$entry"
        fi
    done <<< "$BASELINE"
fi

# -- summary -------------------------------------------------------------

echo
n_crates=$(printf '%s\n' "$crates" | wc -l | tr -d ' ')
if [[ $total_orphans -eq 0 && -z "$stale_baseline" ]]; then
    if [[ "$mode" == "strict" ]]; then
        echo "OK: 0 orphan exports across $n_crates crate(s) audited ($ok_crates with public symbols)."
    else
        echo "OK: 0 orphan exports across $n_crates crate(s) audited ($ok_crates with public symbols; $strict_only_total symbol(s) wired only inside their home crate — see --strict)."
    fi
    exit 0
else
    n_failed=0
    if [[ -n "$failed_crates" ]]; then
        n_failed=$(printf '%s\n' "$failed_crates" | sed '/^$/d' | wc -l | tr -d ' ')
    fi
    if [[ $total_orphans -gt 0 ]]; then
        echo "FAIL: $total_orphans orphan export(s) across $n_failed crate(s):"
        printf '%s\n' "$failed_crates" | sed '/^$/d' | sed 's/^/  - /'
    fi
    if [[ -n "$stale_baseline" ]]; then
        echo "FAIL: stale baseline entries (symbol wired or gone; remove them from BASELINE in this script):"
        printf '%s\n' "$stale_baseline" | sed '/^$/d' | sed 's/^/  - /'
    fi
    exit 1
fi
