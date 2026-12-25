---
id: M3-09
title: JS engine depth 2 — language gaps, GC path, DOM wiring
status: done
branch: task/M3-09
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-06
  - M3-24
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - docs/research/
  - docs/decisions/
  - tasks/M3-09-js-engine-depth-2.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-09 — JS engine depth 2 — language gaps, GC path, DOM wiring

Backlog from M2-04/M2-05/M2-06/M2-12: strict mode, Symbol/BigInt, generators, private fields, timers, derived-this TDZ, Function.prototype.toString source, Reflect.construct newTarget threading, unbounded array-like length loops; statement-granular async suspension + per-statement microtask draining; ?? lexer token; wire-format encoding of function templates; arena GC on the execution path (MaterializedFrame seam, reason recorded in M2-06); Page-level DOM bindings and timers belong to M3-24 (do not duplicate). Dom lang/dir reflection methods + enumerated hidden=until-found + install_globals registration for encoding/navigator builders; TextDecoder full encoding_rs label table + UTF-16 decoding (named-gap TypeError today) and TextEncoder ArrayBuffer/Uint8Array surface (needs typed arrays). Sequence by Test262 failure-cluster yield (M3-06 expands measurement).

## Reachability

Language work reaches pages through M3-24 (renderer → Vortex):
`Interpreter::install_globals` registers `Symbol` (first, so
later builtins can key properties by well-known symbols),
`TextEncoder`/`TextDecoder` and `navigator`; symbol-keyed
property access flows through the tree-walker member paths,
the bytecode VM `GetComputed`/`SetComputed` ops, `Object`/
`Reflect` statics and Proxy traps, all in
`crates/spiral-vortex`. The Test262 smoke harness moved
148/326 → **164/326 (50.3%)**; the harness gate is
floor-based (an area may pass at or above its baseline row),
so the accept command exits 0 without a baseline refresh.
`tests/test262-smoke/baseline.tsv` is outside this task's
`owns:` (`tests/` belongs to M3-46), so the refresh to the
164/326 rows is ticketed to M3-46 below rather than shipped
here — recorded deviation from the original Reachability
text, which assumed the baseline file was in scope.

## Result

Sequenced by measured Test262 failure-cluster yield (verbose
smoke run at claim time): the Symbol cluster, the
strict-receiver wrapper cluster and the number-formatting
cluster were the highest-yield engine-owned items; harness-
owned clusters (`propertyHelper`/`isConstructor` includes,
`async`/`onlyStrict` flags, `$262`) fail closed before engine
code runs and stay with M3-46.

What changed (all in `crates/spiral-vortex/`, plus
`Cargo.lock` for the `encoding_rs` edge):

- **Symbol core.** `JsValue::Symbol(SymbolData)` with a
  realm-unique id behind an `Rc` payload (keeps `JsValue`
  small under clippy's large-variant gate); `Symbol()`
  constructor (`new Symbol()` throws), `Symbol.prototype`
  (`toString`/`valueOf`/`description`/`@@toPrimitive`),
  `Symbol.for`/`keyFor` registry, all 13 well-known symbols
  as string-named constructor properties, `typeof`, strict/
  loose equality, `ToNumber(Symbol)` throws, `String(sym)`
  renders.
- **Symbol-keyed properties.** Object storage is now
  `Vec<(PropKey, PropDesc)>` with `PropKey::Str/Sym` (never
  string-encoded, so no collision with user strings);
  string APIs (`get`/`set`/`own_keys`/`descriptors`, …) keep
  their signatures and string-only views. Key-aware
  get/set/has/delete/own-descriptor/define paths in the
  interpreter (string wrappers delegate), member access,
  destructuring (including object rest), class methods/
  fields (symbol-keyed methods get the empty inferred name),
  object literals and spread, the bytecode VM computed ops,
  Proxy trap key arguments, `Object.getOwnPropertySymbols`,
  `Object.assign`/freeze/seal/`Reflect.ownKeys` over all
  keys, and `ResolvedField.key: PropKey`.
- **Well-known protocol wiring.** `@@toPrimitive` is consulted
  first in `ToPrimitive` (hint names `string`/`number`/
  `default`, non-object enforcement); `Object.prototype.toString`
  honours a string `@@toStringTag` and reports error
  *prototypes* as `[object Object]` via a new internal
  `[[ErrorData]]` flag set only on constructor-created error
  instances;   `Array.prototype.concat` does spec-order
  `ArraySpeciesCreate` + `IsConcatSpreadable` (holes follow
  HasProperty) and constructs its result with the species
  constructor; `Array[Symbol.species]` getter added;
  `Array.prototype[Symbol.iterator]` shares the `values`
  function object; `String.prototype[Symbol.iterator]`
  added; symbol primitives read through `Symbol.prototype`
  (`getPrototypeOf`, `in`, member access).
- **Wrapper receiver coercion.** Most `String.prototype`
  methods now do RequireObjectCoercible + ToString (objects
  convert through `@@toPrimitive`/`toString`) instead of
  rejecting non-string receivers; `toString`/`valueOf` stay
  strict. `trimStart`/`trimEnd` added; trim uses the exact
  JS whitespace set (incl. U+FEFF). `%Number.prototype%` and
  `%Boolean.prototype%` carry their spec primitives (+0 /
  false), fixing prototype-receiver calls.
- **JS number formatting.** `value::number::format_number`
  implements Number::toString radix-10 layout (shortest
  digits, plain notation for decimal-point positions in
  (-6, 21], exponent outside: `1e+21`, `1e-7`, …); used by
  ToString conversions, `Number.prototype.toString(10)`,
  property-key formatting and `JsValue` Display.
- **Encoding globals.** `install_globals` now registers
  `TextEncoder`/`TextDecoder` and `navigator` (previously
  builders with colocated tests only, unreachable from
  scripts). `TextDecoder` resolves labels through
  `encoding_rs` (full WHATWG table; unknown and `replacement`
  labels are `RangeError`), decodes UTF-16LE/BE (incl. the
  `utf-16` label alias, BOM handling and `ignoreBOM` at
  decode time, `fatal` via `had_errors`); canonical
  `encoding` names from `encoding_rs`. Subset kept and
  documented: byte Arrays instead of typed arrays, no
  constructor `fatal`/`ignoreBOM` options or getters.

Verified already-landed backlog items (no work needed, not
re-implemented): timers (`install_timers`, M3-24) and the
`??` lexer/parser/compiler path (M2-05/M2-06).

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy (both runs).
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml -- --verbose`
  (survey, before changes) — TOTAL 148/326 (45.4%), matching
  `baseline.tsv`; failure clusters recorded in analysis.
- `cargo test -p spiral-vortex` — first run 203 passed /
  3 failed (new Symbol tests: well-known constructor
  properties must be string-named, `ToNumber(Symbol)` must
  throw — both fixed spec-side); subsequent runs green.
- `cargo fmt --all` — applied after the first `just check`
  fmt failure.
- `just check` — run 1: fmt diffs only. Run 2: clippy
  `large_enum_variant` on `PromiseReaction` (fixed by the
  `Rc` symbol payload). Run 3: **ALL GREEN** (fmt, clippy
  `-D warnings`, workspace tests, build, orphan-exports and
  doc-drift audits: 0 findings). After the doc-drift-driven
  edits below (feature-map row, STATE lag row, M3-84 accept
  shape), run 4: **ALL GREEN** again, and
  `bash scripts/audit-doc-drift.sh` standalone: 0 findings.
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml`
  (accept, exact command, final tree) — exit 0:
  Array 23/35, Boolean 7/15, Error 2/15, JSON 7/10, Math 9/25,
  Number 16/25, Object 14/25, String 14/25, expressions 16/50,
  global-code 4/10, identifiers 5/10, keywords 10/10,
  literals 9/15, source-text 1/1, statements 10/35, types
  17/20 — **TOTAL 164/326 (50.3%)**, up from 148/326 with no
  area regressing (Array +1 concat, Boolean +2 prototype
  receivers, Error +1 no-error-data, JSON +1 replacer,
  Number +7 prototype/radix formatting, String +4
  coercion/trim).

Deviations: the smoke `baseline.tsv` refresh is not in this
PR (outside `owns:`; see Reachability). New task files
M3-80..M3-85 were created in this PR by necessity (the ADR
0033 leftover rule), outside `owns:` the same way M3-06
filed M3-46. One audit-named doc line rides along under the
AGENTS §4.3 exception: `docs/product-feature-map.md` moves
M3-09 from Open to Shipped. `STATE.md` is not changed in
this PR (an earlier claim here that it gained the M3-09
row was wrong and is removed: the orchestrator updates
`STATE.md` per wave, and glue #190 records merged tasks).

Fix round for the PR #189 review (head `d3c9be7`), all
inside `crates/spiral-vortex/` plus this file:

- **TextDecoder BOM.** `decode()` (which sniffs and can
  switch encoding) is replaced by
  `decode_without_bom_handling` with only the configured
  encoding's own BOM stripped when `ignoreBOM` is false.
  Regression tests: UTF-16LE BOM bytes under `utf-8` decode
  as replacement characters, a UTF-8 BOM under
  `windows-1252` decodes literally, and a matching UTF-8
  BOM is still stripped.
- **`ArraySpeciesCreate` / `concat`.** Nullish species now
  falls back to `%Array%` (not the original constructor);
  a non-array original or a non-constructor `constructor`
  value also falls back to `%Array%`, and a non-nullish
  non-constructor species throws `TypeError` (both edges
  tested). `concat` now actually constructs the species
  constructor with `0` before any `IsConcatSpreadable`
  lookup and populates that result (holes keep their
  index); the `Array` constructor builds on the
  preallocated `this` when constructed, so an Array
  subclass species keeps its subclass prototype. Tested
  with a recording plain-function species and with
  `class MyArray extends Array`.
- **`Object.prototype.toString` tags.** Any object with
  `[[ErrorData]]` reports `"Error"` (subclass instances
  included); error prototypes report `"[object Object]"`;
  `"Symbol"` only for a Symbol primitive or a wrapper
  around one, with `Symbol.prototype` reporting
  `"[object Object]"`. Tested for all of these.
- **Symbol edges.** `Symbol.keyFor` throws `TypeError` for
  non-symbol arguments (the earlier test asserting
  `undefined` is updated);
  `Symbol.prototype[Symbol.toPrimitive]` ignores the hint
  entirely and never throws `RangeError` for a missing or
  invalid hint. Tested.
- **`new String(Symbol('x'))`** throws `TypeError`; plain
  `String(Symbol('x'))` still renders `"Symbol(x)"`.
  Tested both.
- **VM object-literal numeric keys** now use
  `value::number::format_number` like the tree-walker, so
  `1e21` / `1e-7` keys agree across engines; pinned by a
  differential test in `stack_vm`.
- **Descriptor nits.** `Symbol.prototype.description`,
  `Symbol.prototype[Symbol.toPrimitive]` and
  `Array[Symbol.species]` are `configurable: true` per
  spec. Tested via `getOwnPropertyDescriptor`.

Commands run for the fix round, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex decoder_bom_must_match_encoding`
  — pass; `cargo test -p spiral-vortex concat_` — 4 pass;
  `cargo test -p spiral-vortex symbol_` — 9 pass;
  `cargo test -p spiral-vortex array_species_descriptor_is_configurable`
  — pass;
  `cargo test -p spiral-vortex differential_object_numeric_keys_use_js_formatting`
  — pass.
- `cargo fmt --all` — applied (no output).
- `cargo test -p spiral-vortex` — 218 passed, 2 ignored,
  plus 38 `vortex_surface` tests passed.
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml`
  (accept, exact command) — exit 0, **TOTAL 164/326
  (50.3%)**, unchanged per area (no regression; the
  incidental `tests/test262-smoke/Cargo.lock` regeneration
  from that run was reverted as outside `owns:`).
- `just check` — first run exceeded the 120 s tool timeout
  during the wiring audit and was terminated by the
  harness (not a check failure); rerun with a longer
  timeout: **ALL GREEN** (fmt, clippy, workspace tests,
  build, orphan-exports and doc-drift audits: 0 findings).

Fix round 2 for the PR #189 review (head `fc94793`), all
inside `crates/spiral-vortex/` plus this file:

- **`ArraySpeciesCreate` (§9.4.2.3).** Only an `undefined`
  `constructor` (or a nullish species on an object
  `constructor`) falls back to `%Array%`; any other
  non-object `constructor` (`42`, `null`, strings) now
  throws `TypeError`, and `[Symbol.species]` is read from
  object `constructor` values whether or not they are
  themselves constructors (`{ [Symbol.species]: MyArr }`
  constructs `MyArr`; a non-constructor species there
  throws). The earlier test asserting `a.constructor = 42`
  succeeds is replaced by TypeError assertions.
- **`concat` receiver and result writes.** `this` is
  coerced with `ToObject` (`require_object`, now
  `pub(crate)`) before species creation and spreading, so
  `Array.prototype.concat.call(42)` yields a `Number`
  wrapper element and a spreadable string receiver spreads
  into characters (the latter needed boxed-`String`
  length/index presence in `has_property_key` and
  `has_own_property_key`, matching the existing virtual
  get path). Element writes are `CreateDataPropertyOrThrow`:
  a non-extensible species result or a non-configurable
  existing index throws `TypeError` instead of being
  mutated directly. The final `length` goes through
  `Set` (`set_property`, throwing on rejection), so a
  species-prototype `length` setter runs.
- **Array subclass instances keep `class = "Array"`.** The
  class tag now lives in the shared `JsObjectInner` record
  (`JsObject::class()` / `set_class()`, all former `.class`
  field reads updated), so `ArrayCreate` on a subclass
  instance is visible through every handle. Independently,
  `eval_super_call` now records the rebound `this` on the
  frame and a derived constructor with no object return
  yields that bound `this` instead of the preallocated
  instance; `SuperCall` arguments now go through
  `eval_arguments`, so `super(...args)` spreads like other
  calls (previously the rest array was passed whole).
  Regression: `class MyArray extends Array {
  constructor(...args) { super(...args); } }` —
  `new MyArray(1, 2)` is an array of length 2 and its
  `concat` result stays `MyArray`.
- **Engine errors carry `[[ErrorData]]`.**
  `Interpreter::make_error` now calls `set_error_data()`
  like the native error constructors, so caught engine
  errors (and `Promise.any` aggregates built the same
  way) report `[object Error]` from
  `Object.prototype.toString` instead of `[object Object]`.
- **Sloppy writes to Symbol primitives.** `Symbol` joined
  the `Ok(false)` arm in `set_with_receiver_key` alongside
  string/number/boolean, so `var s = Symbol(); s.foo = 1`
  yields `1` in sloppy mode instead of throwing.

Commands run for fix round 2, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex` — first run 225 passed /
  2 failed (the new rest-`super(...args)` spread and the
  spreadable-string `HasProperty` cases above, both fixed
  at the root); final run **227 passed, 0 failed,
  2 ignored**, plus 38 `vortex_surface` tests passed.
- `cargo fmt --all` — applied (no output).
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml`
  (accept, exact command) — exit 0, **TOTAL 164/326
  (50.3%)**, unchanged per area (the incidental
  `tests/test262-smoke/Cargo.lock` regeneration from that
  run was reverted as outside `owns:`).
- `just check` — **ALL GREEN** (fmt, clippy, workspace
  tests, build, orphan-exports and doc-drift audits:
  0 findings).

Left over, each owned by a named task:

- Baseline refresh 148→164 rows and harness fail-closed
  clusters (`propertyHelper`/`isConstructor`/`testTypedArray`
  includes, `async`/`module` flag support, `onlyStrict`
  grading, `$262`): **M3-46** (owns `tests/`).
- BigInt (literals, constructor, operations) and strict mode:
  **M3-80**.
- Generators (`function*`/`yield`) and private fields (`#x`):
  **M3-81**.
- Derived-`this` TDZ, statement-granular async suspension,
  per-statement microtask draining, `Function.prototype.toString`
  source, `Reflect.construct` `newTarget` threading,
  unbounded array-like length bounds, `eval`/`Date` globals:
  **M3-82**.
- RegExp literals/surface, typed arrays + `TextEncoder`
  buffer surface + `TextDecoder` constructor options,
  custom iterator protocol driving, change-array-by-copy
  (`toSpliced` etc.): **M3-83**.
- `spiral-dom` `lang`/`dir` reflection methods, enumerated
  `hidden=until-found`, live reflection accessors: **M3-84**.
- Wire-format encoding of function templates, arena GC on
  the execution path: **M3-85**.
