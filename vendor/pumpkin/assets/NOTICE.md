# Third-party assets and attribution

Atoll contributors revised this notice on 2026-12-29. Atoll retains the data
as published by [Pumpkin-MC/Pumpkin](https://github.com/Pumpkin-MC/Pumpkin/tree/d93303e89fb90750181d11867d7492383399a1c2).
**Redistribution rights remain under review.** This inventory describes the
source tree, including data compiled into the engine. A file's presence
upstream does not establish permission to redistribute it.

Original Pumpkin server and generator code is GPL-3.0-only (see `LICENSE`).
The `pumpkin-plugin-api` and `pumpkin-plugin-wit` crates use MIT OR Apache-2.0.
Minecraft material, including text and structures converted to Rust, remains
© Mojang Studios / Microsoft Corporation and is outside the GPL grant.
See the [Minecraft EULA](https://www.minecraft.net/en-us/eula) and
[Usage Guidelines](https://www.minecraft.net/en-us/usage-guidelines).
Other projects' licenses cover only the work their contributors can license.

## Game files and generated tables

Paths start at the Pumpkin root. Generated Rust filenames below are relative
to `crates/pumpkin-data/src/generated/`. The generators live in
`tools/pumpkin-codegen/src/`.

- **Game data.** The top-level game tables in `assets/*.json` include
  `blocks.json`, `items.json`, `entities.json`, `fluids.json`, `properties.json`,
  packet IDs, sounds, statistics and world generation data. Pumpkin documents
  [Pumpkin-MC/Extractor](https://github.com/Pumpkin-MC/Extractor) as the
  source of game dumps. These feed tables such as `block.rs`, `item.rs`,
  `entity_type.rs`, `fluid.rs`, `packet.rs` and `sound.rs`. The Java version
  in `assets/game_version.json` is 26.4.1. The Extractor revision and a
  per-file generation history for the dumps and test measurements in
  `assets/tests/` were not found.
- **Server data pack.** If the local data pack is absent,
  `crates/pumpkin-data/build.rs` extracts it from a supplied or downloaded
  Java server JAR. The JAR and extracted `assets/datapack/` are absent from
  this source snapshot. Conversions **are included**, among them
  `advancement.rs`, `recipes.rs`, `loot_table.rs`, `tag.rs`, `biome.rs`,
  `noise_settings.rs`, `structures.rs`, `processor_list.rs` and `template_pool.rs`.
- **Structures.** The `structure_template.rs` generator reads NBT under
  `assets/datapack/data/minecraft/structure/` and `assets/tests/datapacks/`.
  Generated `structure_template.rs` includes 1,511 Minecraft templates with
  palettes, packed block placements, block entities and entities, plus four
  separate Pumpkin test templates from `pumpkin-unit-test`.
- **English game text.** `assets/en_us_java.json` and `assets/en_us_bedrock.lang`
  are both embedded by `crates/pumpkin-util/src/translation.rs`.
  The `translations.rs` generator also writes their keys and text into
  `translation.rs` as constants and documentation. These files are distinct
  from Pumpkin's own translations in `assets/translations/`. Exact extraction
  revisions for the language files were not found.

## Bedrock inputs and conversions

The following filenames are under `assets/bedrock/`. Its `README.md` records
the sources. BDS means Minecraft Bedrock Dedicated Server.

| Source and terms | Files and use |
|---|---|
| [CloudburstMC/Data](https://github.com/CloudburstMC/Data), BDS 26.70 dump | `block_states.nbt` converts `block_palette.nbt` to concatenated network NBT for `block.rs`. `runtime_item_states.json`, `item_components.nbt` and `creative_items.json` supply item, creative inventory and recipe data. `recipes.json.gz` and `voxel_shapes.json.gz` are minified and compressed. These and `jigsaw_structure_data.nbt` feed `item.rs`, `bedrock_creative.rs`, `bedrock_recipe.rs`, `bedrock_voxel_shape.rs` and `bedrock_jigsaw.rs`. Individual source revisions were not found for these files. |
| CloudburstMC/Data [dd2130a5f71c598cd6ce59e15bf4af29fdfe5be0](https://github.com/CloudburstMC/Data/blob/dd2130a5f71c598cd6ce59e15bf4af29fdfe5be0/LICENSE), Apache-2.0 | `data_driven_blocks.nbt` contains BDS block definitions embedded in `crates/pumpkin-core/src/world/mod.rs`. Only this file has an explicit Cloudburst revision in the README. |
| [GeyserMC/mappings](https://github.com/GeyserMC/mappings/tree/0afe151e8c522329af5b15b737a4dc11481f6b0d) at `0afe151e8c522329af5b15b737a4dc11481f6b0d`, MIT | `blocks.nbt` and `biomes.json` supply mappings in `block.rs` and `biome.rs`. `item_data_overrides.json` retains nonzero `bedrock_data` values from `items.json` for `item.rs`. |
| [altayofficial/BedrockData](https://github.com/altayofficial/BedrockData/blob/a61264ee7c7e1efc871bfb3c452b3edf4f08bc70/LICENSE) at `a61264ee7c7e1efc871bfb3c452b3edf4f08bc70`, CC0-1.0 | `biome_definitions.nbt` is a compressed BDS 1.26.70 biome registry converted to the wire payload in `bedrock_biome.rs`. |
| [GeyserMC/Geyser](https://github.com/GeyserMC/Geyser/blob/master/core/src/main/resources/bedrock/geometries/geo.json), MIT, revision not found | `player_geometry.json` adapts `geo.json` for player skins. The opacity masks in `crates/pumpkin-core/src/entity/player.rs` also come from Geyser. |

© 2019–2026 GeyserMC and contributors. Retain `assets/bedrock/LICENSE-GEYSER`.
The [mappings notice](https://github.com/GeyserMC/mappings/blob/0afe151e8c522329af5b15b737a4dc11481f6b0d/README.md)
expressly excludes Minecraft material from Geyser's grant.

## Conventional tags

`assets/conventional_tags/data/c/tags/` contains 523 files. The build copies
the `c:` namespace into the local pack for tag generation. Pumpkin credits the
Fabric and NeoForge Conventional / Common Tags specification and lists
Apache-2.0 / MIT. The source revision, individual authors and license
assignment for each file were not found. These remain part of the review.
