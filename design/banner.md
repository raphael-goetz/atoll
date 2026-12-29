# Atoll wordmark

The README uses a looping 1280 × 400 GIF and a matching PNG for readers who
prefer reduced motion. The corners are transparent so the host page shows
through. The two link previews use solid night blue right to the edges.

The block faces follow the Tide lettering. Each cell is an eight-pixel grass
or stone tile. The slogan reads “Make Minecraft networks affordable again”.
Its final two words use the page’s gold. The other words use cream.

## Export

From the repository root, render the stills and the 64 frames with the native
preview tool. The GIF plays at ten frames per second for 6.4 seconds.

```sh
cargo run -p atoll-voyage --bin look -- banner --out banner.png
cargo run -p atoll-voyage --bin look -- social --out social.png
cargo run -p atoll-voyage --bin look -- social --size 1200x630 --out preview.png
cargo run -p atoll-voyage --bin look -- banner --film 64 --every 0.1 --cols 8 --raw --out frames.png
magick frames.png -strip -crop 1280x400 +repage -set delay 10 -loop 0 \
  -layers OptimizeTransparency -set dispose None design/banner.gif
magick banner.png -strip -define png:exclude-chunks=all design/banner.png
magick social.png -strip -define png:exclude-chunks=all design/social.png
magick preview.png -strip -define png:exclude-chunks=all crates/atoll-site/pictures/preview.png
```

## Slogan

`banner-slogan.png` is a one-bit impression of the [page’s Jersey 10](fonts/README.md).
The renderer enlarges each cell to a square of four pixels. To refresh the
mask, render at 224 pixels per em so one type cell occupies exactly 12 pixels.
Use the bundled font, FontTools with Brotli, HarfBuzz and ImageMagick.

```sh
fonttools ttLib.woff2 decompress design/fonts/jersey10/jersey10.woff2 -o jersey.ttf
hb-view jersey.ttf 'Make Minecraft networks affordable again' --font-size=224 --margin=0 --output-file=line.png
magick line.png -trim +repage -sample 279x12! -threshold 50% -strip \
  -define png:exclude-chunks=all design/banner-slogan.png
```
