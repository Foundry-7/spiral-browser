# Bundled Noto faces (M3-57, ADR 0047)

Ten subsetted Noto TrueType faces (Noto Sans ×4,
Noto Serif ×4, Noto Sans Mono ×2 — Mono has no italic
cut, so its oblique index slots alias the upright faces
in `spiral_gyre::fonts`), embedded with `include_bytes!`.
Licence: `LICENSE-Noto-OFL.txt` (SIL Open Font License
1.1; identical for all three families, from
google/fonts `ofl/notosans`, `ofl/notoserif` and
`ofl/notosansmono`).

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

- `a668d2d96eccdb862929398b4268259089c0ada48109c8ad5a22fa4be37868ee` NotoSans-Bold.ttf
- `f8777a34aac2d74685cdc056ccdebe1f3106e1a60179176dbf04508c206200eb` NotoSans-BoldItalic.ttf
- `b1fd4992180cf1ca53646b996ce675513d8ceb56b95a4998e84a8ffc7c4bbfce` NotoSans-Italic.ttf
- `077858535178b82dd0a3635a26ae1ea82d6ac7db51bb1c4e28f8d03ec81ac624` NotoSans.ttf
- `f7e4ac2031084fc61f7d7ee675bcd76b6112adf2f43163ca3ca903d23dcc0da6` NotoSansMono-Bold.ttf
- `aa2dc61ab28d1cfe4d83cd52d857c7abf6ed7a3850cea7a54358efd6bf4843a9` NotoSansMono.ttf
- `ea5fac96568d2e65f1daaf1b67c12c678ef4216e254ea23789ce6f4904774731` NotoSerif-Bold.ttf
- `4ba9eb38cbbd6b0786e25db599d75ef955a8772b3401578ba8d7cb65a9fdb276` NotoSerif-BoldItalic.ttf
- `71d4bbdf8fe6166c04f487157b3ce758e410cb7faaf48126891a36172eaa2d22` NotoSerif-Italic.ttf
- `4e04a229e4f82bdbb5843dce3bb9b5cacae9cd96cfca68b4f15a1f88f8f25d0a` NotoSerif.ttf
