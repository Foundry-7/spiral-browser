# Bundled DejaVu faces (M3-57, ADR 0047)

Twelve subsetted DejaVu 2.37 TrueType faces, embedded with
`include_bytes!` by `spiral_gyre::fonts`. Licence:
`LICENSE-DejaVu.txt` (Bitstream Vera terms plus
public-domain changes; redistribution with notice is
permitted).

## Provenance

- Source archive: `dejavu-fonts-ttf-2.37.zip` from
  <https://sourceforge.net/projects/dejavu/files/dejavu/2.37/dejavu-fonts-ttf-2.37.zip>
- Archive SHA-256 (as published at
  <https://dejavu-fonts.github.io/Download.html> and
  verified at vendoring time):
  `7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a`
- Faces used (full faces): DejaVuSans{,-Bold,-Oblique,-BoldOblique},
  DejaVuSerif{,-Bold,-Italic,-BoldItalic},
  DejaVuSansMono{,-Bold,-Oblique,-BoldOblique}.

## Subsetting

Each face was subsetted once, at vendoring time, with
fonttools 4.60.2 (`pyftsubset` equivalent:
`python3 -m fontTools.subset`):

```
--unicodes=U+0020-02FF,U+0300-036F,U+0370-03FF,U+0400-052F,
  U+2000-206F,U+2070-209F,U+20A0-20CF,U+2100-214F,
  U+2190-21FF,U+2200-22FF,U+FFFD
--layout-features='*' --no-hinting --notdef-glyph
--notdef-outline --name-IDs='0,1,2,4,6,13,14'
```

To regenerate: download the archive above, verify its
SHA-256, extract `ttf/`, run the command per face, and
replace these files (then re-check the hashes below with
`shasum -a 256 *.ttf`).

## File hashes (vendored subsets)

- `8b929a4bb4a50cc97bce87fe92c0f82d5cd413b849ac9740aaa8c6dc954ba61c` DejaVuSans-Bold.ttf
- `4480a4d2b3f8e11b68b3d8182535632e4c939aa590f1c78b85a1da780678747a` DejaVuSans-BoldOblique.ttf
- `56e4b0151a785079f3e217e814236544497a0ce39ce0cef4e0fced3850aa924c` DejaVuSans-Oblique.ttf
- `fd2e434b44e8035aca970bbdf473964297cb68617cda62cb439f3cf04228b998` DejaVuSans.ttf
- `76fb760e9b8155bfd22d4ad31d646b44b3d0547ee51adc80077a64b307652415` DejaVuSansMono-Bold.ttf
- `2378bb0c278aaeee680b543ca751ae744a78e0dd39b92c3a18b264c9ee56dd13` DejaVuSansMono-BoldOblique.ttf
- `e6bf4ff4bd5ce13eb4faaac3fb45144a488fd1f82083dd0f9bf7bcf2237191c9` DejaVuSansMono-Oblique.ttf
- `dfad32042462a8c6d0723e781f104ce03dfbbc79c86c07139dd02d0a3aac0383` DejaVuSansMono.ttf
- `38144baf8a72bb3b70185e27b1cac7e231e3988be5532789ac78d5fbd10582ea` DejaVuSerif-Bold.ttf
- `04c20c3a81dd33edb2836b724f14f99b169468d758a62c3e78dadef8a3c72518` DejaVuSerif-BoldItalic.ttf
- `a0cb46e20acdbe9475645e1aa64fd14a9b76352fe1e6196fece3886a62976520` DejaVuSerif-Italic.ttf
- `be0cd4527944798fba1ae5f7a8187c84208106cd4c91335aba8661b6afcb1f89` DejaVuSerif.ttf
