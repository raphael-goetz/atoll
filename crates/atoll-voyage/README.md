# Voyage

Each chapter has a module under `src/scenes`. The browser and the native
preview both call `scene(name)`. Resize before the first step and whenever
the canvas size or the side reserved for text changes. A step consumes the
current input and queues sounds and page text in `Out`. Read the queues
and clear them before the next step. Drawing must leave the simulation
unchanged.

## Try the guide reader

The guide uses `voyage-reader` on its own. After `cargo xtask site`, assemble
the [test page](tests/reader/index.html) outside the exported site.

```sh
mkdir -p target/reader
cp crates/atoll-voyage/tests/reader/* target/reader/
cp target/site/voyage/reader-*.js target/reader/reader.js
cp target/site/voyage/reader-*.wasm target/reader/
```

Serve `target/reader/` on localhost. Press `/` to focus the search field.
Only now should the browser request `search.json`. The sample query has a
typo and should find both sections. Arrow down twice and press Enter to
reach **Connect**. Try typing a slash in the second field, then try Copy
with clipboard access allowed and blocked.

Run `cargo test -p atoll-voyage --test browser reader_typing -- --ignored --nocapture`
for a native timing sample over 35,000 words.

## Look at a scene

Run `cargo run -p atoll-voyage --bin look -- --help` from the workspace.
In the examples, `look` stands for the built preview binary.

```sh
look title --at 0,0.5,1 --size 480x270,195x422 --time 3 --out title.png
look arena --film 12 --every 0.12 --say game=1,rule=2 --out match.png
look workshop --tap 200,150 --pointer 210,155 --time 0.5 --out item.png
look all --calm --words --out stills.png
look blocks --time 1.4 --out village.png
look blocks --size hero --at 0,0.5,1 --cols 1 --out light.png
look title --size hero,half,small --calm --out frames.png
```

Each size and scroll position starts afresh. Events and taps arrive once
at time zero. Film frames share one simulation running at 60 ticks per
second. The preview prints average and slowest step, draw and display
times, along with raw and packed art sizes. Use `--side` to choose the
text area, `--grey` to judge contrast and `--raw` for pixels without
labels or enlargement.

The page's three framed sizes use a centred composition. `hero` is 400×190,
`half` is 200×150 and `small` is 130×110. Use `--side` to override the layout.

Use the [tile key](art/blocks/README.md) to build a village from a text map.
In the block preview, compare daylight with lamps off at 0, sunset at 0.5
and moonlight at 1. The default 480×270 sheet includes all three tile sizes.

## Bring in new art

```sh
look ink original.png gate.png --key ff00ff --trim --size 96x64 --box
look sheet crates/atoll-voyage/art/arena --out arena-art.png
```

The converter can crop with `--crop x,y,width,height`. It removes the
key colour, trims empty margins if asked, then resizes. Nearest sampling
keeps crisp edges. Box sampling averages the covered area, excluding
transparent colours. Oklab chooses the nearest palette colour. Isolated
dots disappear unless you use `--keep-dots`. Check the result enlarged,
then put the final PNG in [the art folder](art/README.md).

The build checks colours and transparency, writes a compact byte stream
for each frame and generates names under `art`. The [renderer](../atoll-tide/)
unpacks each picture once, when a scene first needs it.
