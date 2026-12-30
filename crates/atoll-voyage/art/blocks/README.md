# Island tiles

Run `look blocks` for the catalogue and a village. Each strip has its own drawings.
Use 16 pixels up close, 8 in the middle distance and 4 for the horizon.
The three masks mark self-lit ink. All tiles are original Atoll artwork.

| Keys | Material in order |
|---|---|
| `g d s c m` | Grass, earth, stone, cobble, mossy stone |
| `b w u v` | Stone, white, blue and violet brick |
| `r R U` | Red roof, red and blue cloth |
| `p l _ f h` | Planks, upright log, top slab, fence, ladder |
| `D E o n t` | Lower door, upper door, window, lantern, torch |
| `L M V *` | Leaves, blossom, vine, flowers |
| `C B k S G` | Chest, barrel, bookshelf, sand, glass |
| `q P W y x` | Gate frame, portal, waterfall, gold, crystal |
| `a K i` | Coral, kelp, ice |

Write a map top down. A space leaves the canvas alone. The origin is at the
left edge, one pixel below the bottom row. Draw the ground first.

```rust
use atoll_voyage::world::blocks::{self, Look};

let house = ["  rrr  ", " rrrrr ", "rrrRrrr", "nlwEwln", " loDol "];
let look = Look { time, ..Look::default() };
blocks::build(frame, &house, x, y, 16, &look);
blocks::cast_with(frame, &house, x, y, 16, &look);
```

`shown` counts occupied cells, from the bottom left across each row. Call
`cast` for complete buildings. Use `cast_with` for partially built or unlit
maps. For a single placement, pass seconds since the event to `place`. Use
`break_block` after removing a cell. It scatters chips for 0.55 seconds.

The first 39 pictures follow the key order above. Then come two alternate
drawings each of `g s p L`, three more frames each of `P W`, and the dark
versions of `o n t`. Keep that order when editing the strips.
