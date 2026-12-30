# Vendored Pumpkin engine

Atoll contributors have modified this copy of
[Pumpkin-MC/Pumpkin](https://github.com/Pumpkin-MC/Pumpkin/commit/d93303e89fb90750181d11867d7492383399a1c2)
since 2026-12-20. The upstream revision is
`d93303e89fb90750181d11867d7492383399a1c2`. The [patch log](PATCHES.md)
lists the changes, dates, affected files and upstream status.

The [engine license](pumpkin/LICENSE) is GPL-3.0-only. The [plugin
API](pumpkin/README.md) has separate terms. Read the [asset
notice](pumpkin/assets/NOTICE.md) for Minecraft data and other third-party material.

## Artwork in Pumpkin

Pumpkin publishes these files under its repository license, GPL-3.0-only,
at the upstream revision above. No separate artwork license or authorship
statement was found in that revision.

| File in `pumpkin/assets/` | Use in the pinned source |
|---|---|
| `default_icon.png` | Pumpkin embeds this as the default server icon in `crates/pumpkin-core/src/server/connection_cache.rs`. |
| `icon.ico` | Icon included in the source tree. No reference from the shipped code was found. |
| `pumpkin-chunk-loading.webp` | The illustration in Pumpkin's own `README.md`. |
