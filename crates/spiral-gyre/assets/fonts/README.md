# Bundled Noto faces (M3-57, ADR 0047; M3-129, ADR 0056)

Ten subsetted Noto TrueType faces (Noto Sans ×4,
Noto Serif ×4, Noto Sans Mono ×2 — Mono has no italic
cut, so its oblique index slots alias the upright faces
in `spiral_gyre::fonts`), embedded with `include_bytes!`.
Licence: `LICENSE-Noto-OFL.txt` (SIL Open Font License
1.1; identical for all three families, from
google/fonts `ofl/notosans`, `ofl/notoserif` and
`ofl/notosansmono`).

Plus three full regular script fallback faces (M3-129,
ADR 0056) appended after the family faces during shaping:
Noto Sans Arabic, Noto Sans Devanagari and Noto Sans JP. They
serve uncovered scripts (Arabic, Devanagari, CJK ideographs) and
are not subsetted.

## Provenance

Static instance TTFs from the Google Fonts CSS API
(v42 Noto Sans, v33 Noto Serif, v37 Noto Sans Mono),
requested 2026-12-24 as
`css2?family=<family>:ital,wght@0,400;0,700;1,400;1,700`
with a legacy user agent so the API serves full TTFs;
each face's family/style/weight was taken from its
`@font-face` block and verified against its name table.
Full (unsubsetted) faces total ~4.9 MB. To regenerate:
re-fetch those blocks, verify the name tables, then run
the subsetting command per face below and replace these
files (then re-check the hashes with
`shasum -a 256 *.ttf`).

## Subsetting

Each face was subsetted once, at vendoring time, with
fonttools 4.60.2 (`pyftsubset` equivalent:
`python3 -m fontTools.subset`):

```
--unicodes=U+0020-02FF,U+0300-036F,U+0370-03FF,U+0400-052F,
  U+2000-206F,U+2070-209F,U+20A0-20CF,U+2100-214F,
  U+2190-21FF,U+2200-22FF,U+25A0-25FF,U+FFFD
--layout-features='*' --no-hinting --notdef-glyph
--notdef-outline --name-IDs='0,1,2,4,6,13,14'
```

Subsetting takes the bundle from ~4.9 MB to ~2.0 MB.
All faces share units-per-em 1000 (asserted in
`spiral_gyre::fonts` tests).

## File hashes (vendored subsets)

- `1e063814a4a53e65cc9055d3136c4ca52e58c09b9e27369be80306f68452d50a` NotoSans-Bold.ttf
- `064ffdbc470a80191f23cbc084b19f9e195b0ba5846b788bc11148e3610496ac` NotoSans-BoldItalic.ttf
- `b26897eaf5f9ffd3f0c7402267c21bafc49f083589c7039632484008619643f2` NotoSans-Italic.ttf
- `a4b37c1e36621736d4ff8f0c57cca09385e481a5b19fbec9c97633d83dbaeb5a` NotoSans.ttf
- `e4a3a0675bbdd58426d7e75bdf5c19fdc2f5a28c8f7e6f710630b3a5df0e4411` NotoSansMono-Bold.ttf
- `fe689171163c6ace40822198eea099ce6e44cb7d3db2c45634a4f717c3c72597` NotoSansMono.ttf
- `9db5f2b64a44abdbcbb029becaedb7b1a8332a3cb254b225fbfa36e476a2e9c8` NotoSerif-Bold.ttf
- `cab89e24a90e0a0d7ea896d72716ea8ba677d477fc54d40ed1d9e491db4e140b` NotoSerif-BoldItalic.ttf
- `ff08a4c024bf5e0225a1110ecf999d202ed3fdad0e5a7abafc40e773f0998a60` NotoSerif-Italic.ttf
- `a12f6a635de37113d8fdab1a4064821fc342d6e2493d923e34aeb7500104af8d` NotoSerif.ttf

## Script fallback faces (vendored full faces, M3-129)

Fetched 2026-12-31 as static regular TTFs from the Google Fonts
CSS API with the legacy user-agent block (which serves full TTF
instances rather than WOFF2 slices): Noto Sans Arabic v33
(192,144 bytes; Arabic block 256/256), Noto Sans Devanagari v33
(215,028 bytes; Devanagari block 128/128) and Noto Sans JP v57
(5,703,608 bytes; CJK ideographs 12,747/20,992, hiragana 93/96,
katakana 96/96). All three share the Noto OFL 1.1 licence
above and units-per-em 1000 (asserted in `spiral_gyre::fonts`
tests). They are full faces, not subsetted; see ADR 0056 for
the measured size decision.

- `146b2193f4aee343a8da5e2295255b04db547d74339a12be51763b3a0081868d` NotoSansArabic.ttf
- `1ec0511798a17f5a137aa83671fded50120f79cecafa7189ad76cc55803bc4ee` NotoSansDevanagari.ttf
- `f037d714109f22d57ce75fd9a6b9d23439c903061fb11106c070b2dcc03f2021` NotoSansJP.ttf
