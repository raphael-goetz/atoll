# Tide

Tide draws the little world behind the Atoll page. It uses the same Rust code
for browser animation and native stills. It has no dependencies.

## Draw a light

Keep a `Frame`, a `Screen` and an RGBA buffer for the lifetime of the canvas.
Clear the frame once per picture. Draw in whole pixels, starting at the top
left. A new picture can reuse the same memory.

```rust
use atoll_tide::{Font, Frame, GLOW, Mood, Screen, ink};

let mut frame = Frame::new(480, 270);
let mut screen = Screen::new();
let mut rgba = vec![0; 480 * 270 * 4];

frame.clear(ink::INDIGO_4);
frame.rect(170, 140, 80, 8, ink::WOOD_3);
frame.shadow(200, 141, 9, 2, ink::INDIGO_2, 12);
frame.rect(198, 129, 5, 11, ink::WOOD_1);
frame.disc(200, 129, 3, ink::GOLD_2 | GLOW);
frame.lamp(200, 129, 30, 240);
frame.text(Font::Small, 215, 132, "Quay 03", ink::WHITE_2);
screen.show(&frame, &Mood::NIGHT, &mut rgba);
```

[The palette](palette.txt) defines every ink. Number zero is transparent.
The high bit marks a self-lit colour. Light adds up to 255 on a separate
plane. It can reach ink drawn before or after a lamp. A beam starts facing
right and turns clockwise in radians. Its spread is the angle from its
centre to either edge.

`Mood::PLAIN` keeps the painted colours. Other moods multiply each RGB
channel by its shade or lamp factor, then mix in haze. Haze is an RGB
triple in 0–255 and fog is its share in 0–1. Use `Mood::mix` to change the
light as the visitor scrolls. A screen remembers the colours for each
light level it has seen in the current mood.

## Move a sprite

Coordinates place the anchor. Ordinary [packed art](../atoll-voyage/art/)
uses the middle of the last row, including that row. A `layer-` picture
starts at its top left. Mirroring keeps the anchor in place. Use
`Sprite::part` when setting up a scene, since it allocates a new picture.
A strip's `looped` method takes seconds and frames per second.

`How::default()` paints the whole sprite. Change `seen` from 0 to 16 to
bring it into view. The dither moves with the picture. Use a single
`solid` ink for a silhouette or `ramp_swap` to change clothing while
keeping the lights. `above(y)` ends just before row y and `below(y)`
includes that row. For ripples, `copy_rows` moves both ink and light,
with a horizontal offset for each row. Overlapping copies are safe.

See [the native preview](../atoll-voyage/README.md) to check a scene at
different sizes, times and scroll positions.
