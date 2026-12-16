// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// Minimal TOML reader for agents/toolchain.toml.
// Supports: [table] and [a.b] headers, key = "string" | 'literal' | true/false | number | [array of those], # comments.
// Deliberately small: no dependency, so doctor runs before worktree prep.

function parseValue(src, at) {
  let i = at;
  const ch = src[i];
  if (ch === '"') {
    let out = '';
    i++;
    while (i < src.length && src[i] !== '"') {
      if (src[i] === '\\') {
        const n = src[i + 1];
        out += n === 'n' ? '\n' : n === 't' ? '\t' : n;
        i += 2;
      } else out += src[i++];
    }
    return [out, i + 1];
  }
  if (ch === "'") {
    const end = src.indexOf("'", i + 1);
    return [src.slice(i + 1, end), end + 1];
  }
  if (ch === '[') {
    const arr = [];
    i++;
    for (;;) {
      while (/[\s,]/.test(src[i])) i++;
      if (src[i] === ']') return [arr, i + 1];
      const [v, next] = parseValue(src, i);
      arr.push(v);
      i = next;
    }
  }
  const m = /^[^\s,\]#]+/.exec(src.slice(i));
  const raw = m[0];
  const v =
    raw === 'true' ? true : raw === 'false' ? false : Number.isNaN(Number(raw)) ? raw : Number(raw);
  return [v, i + raw.length];
}

export function parseToml(text) {
  const root = {};
  let table = root;
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const header = /^\[([^\]]+)\]/.exec(line);
    if (header) {
      table = root;
      for (const part of header[1].split('.')) table = table[part.trim()] ??= {};
      continue;
    }
    const eq = line.indexOf('=');
    if (eq < 0) throw new Error(`toolchain.toml: cannot parse line: ${line}`);
    const key = line.slice(0, eq).trim().replace(/^"|"$/g, '');
    const rest = line.slice(eq + 1).trimStart();
    table[key] = parseValue(rest, 0)[0];
  }
  return root;
}
