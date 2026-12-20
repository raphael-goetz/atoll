# Studio web fonts

The four upright WOFF2 files total 409,468 bytes. Each directory includes the
upstream SIL Open Font License 1.1. Keep each notice with its font when
redistributing the bundle. Browsers can use local fallback fonts for characters
outside the subsets.

| Family | Upstream file in [the pinned Google Fonts tree](https://github.com/google/fonts/tree/ba5b6e57f9ba58c967fbe54dafb5eaa12fcc77c9/ofl) | Weight | Bytes |
|---|---|---|---:|
| Jersey 10 | `jersey10/Jersey10-Regular.ttf` | 400 | 18,912 |
| Tiny5 | `tiny5/Tiny5[BLED,JITT,ROND,wdth,wght].ttf` | 400 | 10,508 |
| Noto Sans | `notosans/NotoSans[wdth,wght].ttf` | 100–900 | 200,144 |
| Noto Sans Mono | `notosansmono/NotoSansMono[wdth,wght].ttf` | 100–900 | 179,904 |

## Choosing the label face

We compared uppercase actions, numbers and accented labels at 16, 18 and
20px. The measurements below are trimmed ink bounds for **SAVE CHANGES**
in regular weight at 16px, rendered with HarfBuzz 14.4.0 at default spacing.
The first four candidates come from the pinned tree above.

| Face | Ink bounds | What mattered for short labels |
|---|---|---|
| Tiny5 | 114 × 10 | Five rows of crisp 2px cells, clear counters and enough space between words. Use 16px with normal tracking. |
| Pixelify Sans | 106 × 11 | Finer strokes and softer diagonals at this size. |
| Silkscreen | 136 × 11 | Open spacing takes extra room in narrow table headings. |
| Micro 5 | 66 × 8 | Narrow letters leave little space inside counters. |
| [Pixeloid Sans](https://www.dafont.com/pixeloid-sans.font) | 123 × 13 | Taller letters and thinner strokes compete with the headings. |

## Refreshing the assets

Use the four files and adjacent `OFL.txt` notices from the same revision.
The one-time conversion used FontTools 4.55.3 with Brotli 1.2.0. Normal builds
use the checked-in assets directly.

1. Use Jersey 10 as-is for the subsetting input. For both Noto families run
   `fonttools varLib.instancer --no-recalc-timestamp source.ttf wdth=100 -o input.ttf`
   to keep the weight axis at standard width. For Tiny5 use
   `fonttools varLib.instancer --no-recalc-timestamp source.ttf wght=400 wdth=100 ROND=0 BLED=0 JITT=0 -o input.ttf`.
2. Run the following command on each input, naming the result after the family
   directory. The ranges retain available Latin and Latin Extended letters,
   combining marks, punctuation, currency and common UI symbols.

```sh
pyftsubset input.ttf --flavor=woff2 --output-file=family.woff2 \
  --layout-features+='tnum,zero' --name-IDs='0,1,2,3,4,5,6,13,14' \
  --unicodes=U+0000-024F,U+02B0-036F,U+1AB0-1AFF,U+1E00-1EFF,U+2000-206F,U+20A0-20CF,U+2116,U+2122,U+2190-2199,U+2212,U+2215,U+221E,U+2260,U+2264-2265,U+25CC,U+2C60-2C7F,U+A720-A7FF,U+AB30-AB6F,U+FEFF,U+FFFD,U+10780-107BF,U+1DF00-1DFFF
```
