# Voyage artwork

Each folder under this one becomes a Rust module. Put original, palette-only
PNG files in your folder. Alpha must be 0 or 255. A normal image has its
anchor on the middle pixel of its last row. A name starting with `layer-`
puts the anchor at the top left instead.

- `title/gate.png` gives `frame.draw(&art::title::GATE, x, y)`.
- `title/bird@8.png` gives `art::title::BIRD.looped(time, 8.0)`. Place eight
  equal frames side by side, with the same baseline in each.
- `gate.glow.png` or `bird.glow.png` is a mask at the full image size.
  Use white on black, or opaque marks on transparency. Masked ink shines in
  the dark. Empty source pixels always stay empty.

Run `look ink --help` for the conversion options. Keep working images outside
the art folder. The build checks every PNG, including unused pictures.
