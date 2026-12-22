"""Doc-drift checks that compare documents with the code, tasks and gates.

Called by scripts/audit-doc-drift.sh, which documents each check:

    python scripts/doc_drift_facts.py <root> <check>

Prints one `file:line: message` per finding. `self-test` breaks a
small fixture repository one way at a time and fails unless each check
notices. Standard library only.
"""

import pathlib
import re
import sys
import tempfile

FRONT_DOOR = [
    "README.md", "SECURITY.md", "CONTRIBUTING.md", "AGENTS.md", "PLAN.md",
    "docs/architecture.md", "docs/product-feature-map.md",
]
# The only crates allowed `unsafe` (ADRs 0028 and 0039).
UNSAFE_CRATES = {"spiral-sandbox-winlaunch", "spiral-socket-handoff"}
# Waves are two or three tasks; past this many unrecorded finished
# tasks, STATE.md has missed a checkpoint.
STATE_LAG_LIMIT = 4

TASK = re.compile(r"\bM\d+-\d+\b")
# Wording that says something is unfinished.
PENDING = re.compile(
    r"\b(not yet|no \w+ yet|yet to|pending|unwired|not wired|awaiting|"
    r"still to (do|land|come)|until|once|will be|is planned|are planned)\b", re.I)


class Repo:
    def __init__(self, root):
        self.root = pathlib.Path(root)
        self.status = {}
        for path in sorted((self.root / "tasks").glob("*.md")):
            front = path.read_text(encoding="utf-8").split("---")
            head = front[1] if len(front) > 2 else ""
            ident = re.search(r"^id:\s*(\S+)", head, re.M)
            state = re.search(r"^status:\s*(\S+)", head, re.M)
            if ident and state:
                self.status[ident.group(1).strip("\"'")] = state.group(1).strip("\"'")

    def read(self, name):
        path = self.root / name
        return path.read_text(encoding="utf-8") if path.is_file() else ""

    def done(self, task):
        return self.status.get(task) == "done"

    def crates(self):
        return sorted(p.parent.name for p in self.root.glob("crates/*/Cargo.toml"))


def line_of(text, offset):
    return text.count("\n", 0, offset) + 1


def cells(line):
    return [c.strip() for c in line.strip().strip("|").split("|")]


def table_rows(text):
    """Yield (line number, cells) for every table body row."""
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith("|") and not re.match(r"^\|[\s:|-]+$", line):
            yield number, cells(line)


def check_decisions(repo):
    index_name = "docs/decisions/README.md"
    index = repo.read(index_name)
    seen = {}
    for path in sorted((repo.root / "docs/decisions").glob("[0-9]*.md")):
        name = f"docs/decisions/{path.name}"
        number = path.name[:4]
        if number in seen:
            yield name, 1, f"ADR {number} is also {seen[number]}; give one the next free number"
        seen[number] = path.name
        title = path.read_text(encoding="utf-8").splitlines()[0]
        if number not in title:
            yield name, 1, f"title does not carry ADR number {number}: '{title}'"
        if number not in index:
            yield index_name, 1, f"ADR {number} ({path.name}) is not in the index"
    archived = {p.name[:4] for p in repo.root.glob("archive/*/docs/decisions/[0-9]*.md")}
    reserved = set(re.findall(r"\b(\d{4})\s+reserved", index))
    known = set(seen) | archived | reserved
    for name in FRONT_DOOR + ["STATE.md", "gates/M3.md"]:
        text = repo.read(name)
        for match in re.finditer(r"\bADRs?[ \n]+(\d{4})\b", text):
            if match.group(1) not in known:
                yield name, line_of(text, match.start()), f"ADR {match.group(1)} does not exist"


def check_gate_rows(repo):
    for path in sorted((repo.root / "gates").glob("M*.md")):
        name = f"gates/{path.name}"
        text = path.read_text(encoding="utf-8")
        if re.search(r"^status:\s*waived", text, re.M):
            continue
        for number, row in table_rows(text):
            tasks = TASK.findall(row[1]) if len(row) == 4 else []
            if not tasks:
                continue
            met = row[3].lower().lstrip("*").startswith("met")
            unfinished = [t for t in tasks if not repo.done(t)]
            if met and unfinished:
                yield name, number, f"row is Met but {', '.join(unfinished)} is not done"
            if not met and not unfinished:
                yield name, number, (
                    f"{', '.join(tasks)} done but the row is not Met; run its proof and "
                    "update it, or name the task that owns what is left")


def check_crates(repo):
    crates = repo.crates()
    arch_name = "docs/architecture.md"
    arch = repo.read(arch_name)
    listed = {}
    for number, row in table_rows(arch):
        match = re.fullmatch(r"`(spiral-[a-z-]+)`", row[0])
        if match:
            listed[match.group(1)] = number
    agents = repo.read("AGENTS.md")
    for crate in crates:
        if crate not in listed:
            yield arch_name, 1, f"crate {crate} has no row in the crate table"
        if not re.search(rf"\b{crate}`", agents):
            yield "AGENTS.md", 1, f"crate {crate} is missing from the layout table"
    for crate, number in listed.items():
        if crate not in crates:
            yield arch_name, number, f"crate {crate} does not exist"
    for name in FRONT_DOOR:
        text = repo.read(name)
        for match in re.finditer(r"\ball (\d+) crates\b", text):
            if int(match.group(1)) != len(crates):
                yield name, line_of(text, match.start()), (
                    f"says {match.group(1)} crates; there are {len(crates)}")


def check_pending(repo):
    """A sentence that calls work unfinished and names only done tasks."""
    for name in FRONT_DOOR:
        text = repo.read(name)
        for match in re.finditer(r"(?:[^.;|\n]|\.(?=\S)|\n(?![\n|#-]))+", text):
            sentence = match.group(0)
            tasks = TASK.findall(sentence)
            if tasks and PENDING.search(sentence) and all(map(repo.done, tasks)):
                start = match.start() + len(sentence) - len(sentence.lstrip())
                yield name, line_of(text, start), (
                    f"calls finished work unfinished ({', '.join(sorted(set(tasks)))} done): "
                    f"'{' '.join(sentence.split())[:110]}'")
    # The feature map's Shipped and Open columns.
    name = "docs/product-feature-map.md"
    for number, row in table_rows(repo.read(name)):
        if len(row) != 3:
            continue
        for task in TASK.findall(row[1]):
            if not repo.done(task):
                yield name, number, f"{task} is listed as shipped but is not done"
        for task in TASK.findall(row[2]):
            if repo.done(task):
                yield name, number, f"{task} is listed as open but is done"


def check_scores(repo):
    gate = repo.read("gates/M3.md")
    latest = {}
    for score, total in re.findall(r"\b(\d+)/(1513|326)\b", gate):
        latest[total] = score  # rows are oldest first
    for name in FRONT_DOOR:
        text = repo.read(name)
        for total, score in latest.items():
            percent = f"{100 * int(score) / int(total):.1f}"
            for match in re.finditer(rf"\b(\d+)/{total}\b(?:\**\s*\((\d+\.\d)%\))?", text):
                shown = match.group(2)
                if match.group(1) != score or (shown and shown != percent):
                    yield name, line_of(text, match.start()), (
                        f"score '{match.group(0)}' differs from gates/M3.md: "
                        f"{score}/{total} ({percent}%)")


def check_unsafe(repo):
    keyword = re.compile(r"\bunsafe\s*(\{|fn\b|impl\b|extern\b|trait\b)")
    found = {}
    for path in sorted(repo.root.glob("crates/*/src/**/*.rs")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if keyword.search(line.split("//")[0]):
                relative = path.relative_to(repo.root)
                found.setdefault(relative.parts[1], (relative.as_posix(), number))
    for crate, (name, number) in found.items():
        if crate not in UNSAFE_CRATES:
            yield name, number, f"unsafe in {crate}; only {', '.join(sorted(UNSAFE_CRATES))} may use it"
        elif crate not in repo.read("SECURITY.md"):
            yield "SECURITY.md", 1, f"{crate} uses unsafe but is not named"


def check_unused_deps(repo):
    root = repo.read("Cargo.toml")
    section = re.search(r"^\[workspace\.dependencies\]\n(.*?)(?=^\[|\Z)", root, re.M | re.S)
    declared = re.findall(r"^([\w-]+)\s*=", section.group(1), re.M) if section else []
    manifests = "\n".join(
        p.read_text(encoding="utf-8") for p in repo.root.glob("crates/*/Cargo.toml"))
    unused = {
        d for d in declared
        if not d.startswith("spiral-")
        and not re.search(rf"^{re.escape(d)}(\.workspace)?\s*=", manifests, re.M)
    }
    name = "docs/architecture.md"
    text = repo.read(name)
    match = re.search(r"used by no crate.*?\n\n", text, re.S)
    if not match:
        if unused:
            yield name, 1, "missing the 'used by no crate' dependency list"
        return
    listed = set(re.findall(r"`([\w-]+)`", match.group(0)))
    for dep in sorted(unused ^ listed):
        why = "is unused but not listed" if dep in unused else "is listed as unused but is not"
        yield name, line_of(text, match.start()), f"dependency {dep} {why}"


def check_state(repo):
    text = repo.read("STATE.md")
    # Only a task's own row records it; a mention elsewhere does not.
    record = "\n".join(row[0] for _, row in table_rows(text.split("\n## Next")[0]))
    recorded = set(TASK.findall(record))
    for phase, first, last in re.findall(r"\bM(\d+)-(\d+)…M\d+-(\d+)", record):
        recorded |= {f"M{phase}-{n:02}" for n in range(int(first), int(last) + 1)}
    missing = [t for t in repo.status if repo.done(t) and t not in recorded]
    if len(missing) > STATE_LAG_LIMIT:
        yield "STATE.md", 1, (
            f"{len(missing)} finished tasks are not recorded ({', '.join(sorted(missing))}); "
            "the orchestrator records the wave before more tasks finish")


# Statements that used to be true: pattern, why it is retired. Add a
# row whenever a claim about the browser stops being true and no check
# above would notice. Spaces match across line breaks.
RETIRED = [
    ("no windowed shell|no windowing|no window yet", "the window landed (M3-01)"),
    ("HTTP/1\\.1 today|HTTP-only so far|https pending|https rejected", "HTTPS landed (M2-10)"),
    ("HTTPS wiring is still landing|TLS, real DNS, .{0,60} are the active work", "HTTPS landed (M2-10)"),
    ("stub resolver", "real DNS landed (M2-10)"),
    ("agent-safety grants and advisory copilot described in the README are in design",
     "the gate and MCP bridge landed (M2-18, M2-21)"),
    ("no OS sandbox is applied|sandbox currently applies nothing|sandbox.{0,4} enforces nothing",
     "renderers run sandboxed (M3-08)"),
    ("renders? pages inside the browser process", "the window uses renderer processes (M3-19)"),
    ("not yet (apply|install) the HSTS", "the policy suite is installed on navigation (M3-22)"),
    ("trust level is not yet derived", "trust comes from the page (M3-20)"),
    ("zero `?unsafe`?", "two crates wrap Windows calls with unsafe (ADRs 0028, 0039)"),
]


def check_claims(repo):
    for name in FRONT_DOOR:
        text = repo.read(name)
        for pattern, why in RETIRED:
            for match in re.finditer(pattern.replace(" ", r"\s+"), text, re.I):
                claim = " ".join(match.group(0).split())
                yield name, line_of(text, match.start()), f"retired claim '{claim}': {why}"


CHECKS = {
    "claims": check_claims,
    "decisions": check_decisions,
    "gate-rows": check_gate_rows,
    "crates": check_crates,
    "pending": check_pending,
    "scores": check_scores,
    "unsafe": check_unsafe,
    "unused-deps": check_unused_deps,
    "state": check_state,
}

FIXTURE = {
    "tasks/a.md": "---\nid: M3-01\nstatus: done\n---\n",
    "tasks/b.md": "---\nid: M3-02\nstatus: todo\n---\n",
    "crates/spiral-a/Cargo.toml": "[dependencies]\nused.workspace = true\n",
    "crates/spiral-a/src/lib.rs": "// unsafe { in a comment }\n",
    "crates/spiral-socket-handoff/Cargo.toml": "",
    "crates/spiral-socket-handoff/src/lib.rs": "fn f() { unsafe { g() } }\n",
    "Cargo.toml": "[workspace.dependencies]\nused = \"1\"\nspare = \"1\"\n",
    "docs/decisions/README.md": "0008 pillars, 0009 reserved by a draft\n",
    "docs/decisions/0008-x.md": "# ADR 0008 — X\n",
    "docs/architecture.md": (
        "| Crate | Status |\n|---|---|\n| `spiral-a` | Fine |\n| `spiral-socket-handoff` | Fine |\n\n"
        "Declared but used by no crate: `spare`.\n\n"),
    "docs/product-feature-map.md": "| Area | Shipped | Open |\n|---|---|---|\n| X | M3-01 | M3-02 |\n",
    "AGENTS.md": "`crates/spiral-a`, `spiral-socket-handoff` (ADR 0008, ADR 0009)\n",
    "README.md": "All good: all 2 crates, 654/1513 (43.2%). Scripts do not run\nyet and are pending M3-02.\n",
    "SECURITY.md": "Uses unsafe: spiral-socket-handoff. M3-01 shipped. Later is pending.\n",
    "gates/M3.md": (
        "---\nstatus: pending\n---\n| C | T | P | S |\n|---|---|---|---|\n"
        "| x | M3-01 | p | **Met** |\n| y | M3-02 | p | Pending |\n| wave | 600/1513 |\n| wave | 654/1513 |\n"),
    "STATE.md": "| M3-01 | done |\n",
}
# (check, file, old text, new text): each must produce a finding.
# Empty old text creates the file.
BREAKS = [
    ("claims", "README.md", "Scripts", "No OS sandbox\nis applied. Scripts"),
    ("decisions", "docs/decisions/0008-y.md", "", "# ADR 0008 — Y\n"),
    ("decisions", "docs/decisions/0010-z.md", "", "# ADR 0010 — Z\n"),
    ("decisions", "docs/decisions/0008-x.md", "0008", "0007"),
    ("decisions", "AGENTS.md", "0009", "0099"),
    ("gate-rows", "gates/M3.md", "**Met**", "Pending"),
    ("gate-rows", "gates/M3.md", "p | Pending", "p | Met"),
    ("crates", "crates/spiral-b/Cargo.toml", "", "\n"),
    ("crates", "docs/architecture.md", "`spiral-a`", "`spiral-gone`"),
    ("crates", "README.md", "2 crates", "3 crates"),
    ("pending", "README.md", "M3-02", "M3-01"),
    ("pending", "SECURITY.md", "M3-01 shipped", "Sandboxing is not yet\napplied (M3-01)"),
    ("pending", "docs/product-feature-map.md", "| M3-02", "| M3-01"),
    ("scores", "README.md", "654", "600"),
    ("scores", "README.md", "43.2", "45.0"),
    ("unsafe", "crates/spiral-a/src/lib.rs", "// unsafe", "unsafe"),
    ("unsafe", "SECURITY.md", "spiral-socket-handoff", "nothing"),
    ("unused-deps", "Cargo.toml", "spare", "other"),
    ("state", "tasks/c.md", "", None),
]


def self_test():
    name = "scripts/doc_drift_facts.py"

    def run(changes, check):
        with tempfile.TemporaryDirectory() as folder:
            files = dict(FIXTURE)
            files.update(changes)
            for path, body in files.items():
                target = pathlib.Path(folder, path)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(body, encoding="utf-8")
            return list(CHECKS[check](Repo(folder)))

    for check in CHECKS:
        for finding in run({}, check):
            yield name, 1, f"self-test: {check} fires on a clean fixture: {finding}"
    for check, path, old, new in BREAKS:
        if new is None:
            changes = {
                f"tasks/t{n}.md": f"---\nid: M3-{n}\nstatus: done\n---\n"
                for n in range(50, 51 + STATE_LAG_LIMIT)}
        elif old and old not in FIXTURE[path]:
            yield name, 1, f"self-test: '{old}' is not in fixture {path}"
            continue
        else:
            changes = {path: FIXTURE[path].replace(old, new) if old else new}
        if not run(changes, check):
            yield name, 1, f"self-test: {check} missed '{old}' -> '{new}' in {path}"


def main():
    root, check = sys.argv[1], sys.argv[2]
    findings = self_test() if check == "self-test" else CHECKS[check](Repo(root))
    out = "".join(f"{f}:{n}: {m}\n" for f, n, m in findings)
    sys.stdout.buffer.write(out.encode("utf-8"))


if __name__ == "__main__":
    main()
