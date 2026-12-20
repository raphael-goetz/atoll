# Design sources and decisions

[Guide](README.md) · [Components](components.md) · [Screens](screens.md) · [Atoll tokens](../../design/tokens.json)

The strongest precedent for a day in Studio is the shop dashboard. The public site gives Minecraft a visible place in the brand, and the conversion tool shows how to give an editor its own working grid. Atoll combines those ideas with a warmer accent and quieter surfaces.

These are observations from the supplied local checkouts. Paths use `owner/repo/path` and optional source lines. Hex equivalents of OKLCH colors are rounded to the nearest 8-bit sRGB channel. Pixel equivalents of rem sizes assume a 16px root. Utility names are preserved where they describe the source more precisely. Reference colors are historical evidence. Use the [Atoll contrast tables](README.md) and tokens for production pairings.

## What belongs to which system

- The site and docs configure shadcn’s `new-york` style with Lucide. Shop admin configures `base-luma` with Lucide and describes its Base UI components as using the “pigeon” theme. A standalone Pigeon checkout or shared o7studios web design package was **not found** in the supplied set. The actual admin theme is in the app stylesheet. See `o7studios/o7studios-web/components.json:2–13`, `o7studios/documentation/components.json:2–20`, `o7studios/shop-admin/components.json:2–13`, `o7studios/shop-admin/README.md:27–28`, `o7studios/shop-admin/package.json` and `o7studios/shop-admin/app/globals.css:115–129,238–240`.
- A separate **in-game** system defines flat, bevel and web skins, including raised button plates. Its configuration sets surface `#10213A`, raised `#16304F`, primary `#47D0FE`, gold `#EBBE42`, text `#F2F7FF`, success `#41E85D` and danger `#F03762`. See `o7studios/server-ui/plugin/src/main/java/studio/o7/heldenUi/component/ThemeStyle.java:3–20`, `o7studios/server-ui/plugin/src/main/java/studio/o7/heldenUi/component/ButtonStyle.java:13–30` and `o7studios/server-ui/plugin/src/main/resources/config.yml:3–16`.
- An actual reusable web package, `@hoprift/components`, exports Studio, theme CSS, charts, primitives, selects and icon sets. See `hoprift/components/package.json:2–20`. Its visual differences are recorded below.
- `o7studios/harpune/` contained only Git metadata in the supplied checkout. UI files, assets and theme tokens were **not found**.

**Atoll decision.** Keep one set of semantic tokens for the Dioxus shell. Give game previews their own rendering rules. Recreate the useful interactions in Rust and draw the stepped island from scratch. No reference component code, logos, font binaries or icon artwork are required.

## Public site and documentation

The public site puts a dark class on the body. The CSS also defines light values. The docs load the Fumadocs neutral preset and a closely related palette. See `o7studios/o7studios-web/src/app/layout.tsx:82`, `o7studios/o7studios-web/src/app/globals.css:40–43,80–147` and `o7studios/documentation/app/global.css:1–18,83–213`.

| Site role | Dark | Light |
|---|---|---|
| Page / foreground | `#0A0A0A` / `#FAFAFA` | `#FFFFFF` / `#0A0A0A` |
| Card and popover | `#171717` | `#FFFFFF` |
| Primary / on primary | `#E5E5E5` / `#171717` | `#171717` / `#FAFAFA` |
| Secondary, muted and accent fills | `#262626` | `#F5F5F5` |
| Muted text | `#A1A1A1` | `#737373` |
| Border / input | `#373737` / white at 15% | `#E5E5E5` / `#E5E5E5` |

Both use a 0.625rem radius with −4, −2, 0 and +4px offsets, giving 6, 8, 10 and 14px. The docs dark border uses white at 10%. See the stylesheet ranges above.

| Pattern | What the source does | Evidence |
|---|---|---|
| Display and copy | Declares Minecraft Ten, Seven, Five, Five Bold, Jersey Ten and Noto Sans. The hero uses Jersey Ten at `text-6xl` → `text-7xl`, tracking −0.02rem, leading 12 → 14. Noto Sans copy sits at `text-xl leading-8` inside 25rem. The video uses `brightness-15`. | `o7studios/o7studios-web/src/app/globals.css:163–250` · `o7studios/o7studios-web/src/components/pages/home/hero.tsx:10–41` |
| Grid and hierarchy | Alternating half-width copy and 16∶9 art use horizontal gap 20 and vertical gap 6 on the utility scale. Stats progress through 2, 3 and 4 columns. Minecraft Five figures use `text-4xl` → `text-5xl`, with Jersey Ten `text-3xl` labels and Noto Sans detail. | `o7studios/o7studios-web/src/components/pages/home/services.tsx:30–65` · `o7studios/o7studios-web/src/components/pages/home/stats.tsx:5–16` |
| Actions and cards | Default buttons use Minecraft Five, `h-12`, a border, `shadow-xs`, `size-4` SVGs and a 2px focus ring with 2px offset. Basic cards have a 2px border, gap 6 and padding 6. Bento cards use a 1px white 10% edge and inset `0 -20px 80px -20px #FFFFFF1F` in dark mode. | `o7studios/o7studios-web/src/components/ui/button.tsx:7–26,42–46` · `o7studios/o7studios-web/src/components/ui/card.tsx:10,68` · `o7studios/o7studios-web/src/components/magicui/bento-grid.tsx:49–61` |
| Identity and motion | A 120px pixel-rendered PNG sits beside Lucide controls. A downward black 80% → transparent gradient changes to a blurred 90% surface with `shadow-2xl` over 300ms. Menu art tilts 8° over 150ms. Blur-fade defaults to 6px offset, 6px blur, 400ms ease-out and 40ms initial delay. Page transitions use two black shutters at 600ms ease-in-out. | `o7studios/o7studios-web/src/components/global/header.tsx:12,42–49,169–184` · `o7studios/o7studios-web/src/components/magicui/blur-fade.tsx:35–72` · `o7studios/o7studios-web/src/components/view-transition.tsx:97–133` |
| Reading surface | Inter, centered `max-w-sm` card, `rounded-xl`, `p-6 space-y-6`, semibold `text-xl` heading and muted `text-sm` copy. | `o7studios/documentation/app/layout.tsx:3,43` · `o7studios/documentation/app/page.tsx:9–22` |

**Atoll decision.** Put the game character in the island mark and the content itself. Use Space Grotesk for display, Geist for controls and Geist Mono for technical values. Reserve large illustrative compositions for onboarding. Keep monitoring pages selectable and immediately readable during navigation.

## Operations and dashboard surfaces

Shop admin maps HeroUI colors onto shadcn roles, uses fill to separate surfaces, and follows the system scheme until explicitly overridden. All values in this table come from `o7studios/shop-admin/app/globals.css:115–222`.

| Role | Dark | Light |
|---|---|---|
| Page / foreground | `#060607` / `#ECEDEE` | `#FFFFFF` / `#11181C` |
| Card and popover | `#18181B` | `#FFFFFF` |
| Muted fill / text | `#27272A` / `#A1A1AA` | `#F4F4F5` / `#71717A` |
| Hairline and input | `#27272A` | `#E4E4E7` |
| Primary and focus / on primary | `#006FEE` / `#FFFFFF` | `#006FEE` / `#FFFFFF` |
| Active sidebar fill / label | `#001731` / `#66AAF9` | `#F4F4F5` / `#006FEE` |
| Success / soft fill | `#17C964` / `#074720` | `#17C964` / `#D1F4E0` |
| Warning / soft fill | `#F5A524` / `#4A320B` | `#F5A524` / `#FDEDD3` |
| Destructive / soft fill | `#F31260` / `#49051D` | `#F31260` / `#FDD0DF` |
| Magnitude, low → high | `#002E62 #004493 #005BC4 #006FEE #338EF7` | `#CCE3FD #99C7FB #66AAF9 #338EF7 #006FEE` |
| Category slots 1–4 | `#905FFE #C99A10 #F34FA0 #E97817` | `#812CFE #8F6B09 #CB0278 #B25201` |
| Category slots 5–8 | `#0EB87F #F4454F #3B9EFF #22B23C` | `#038660 #D40924 #0274C7 #098926` |

The status values above are base swatches. Actual success and warning badge labels mix in 40% and 45% foreground respectively. The badge pairs an optional current-color dot with text. Status, quantity and category have separate roles. See `o7studios/shop-admin/components/badges.tsx:9–24` and `o7studios/shop-admin/app/globals.css:55–94,176–201`.

| Pattern | Implementation and evidence |
|---|---|
| Shell | Both dashboards define 16rem desktop, 18rem mobile and 3rem icon widths, with 200ms linear transitions. Both have sticky `h-14` headers. The shop adds breadcrumb truncation and Ctrl/⌘ K search. See `o7studios/shop-admin/components/ui/sidebar.tsx:30–32,221–233`, `o7studios/shop-admin/components/site-header.tsx:53–109`, `o7studios/owl/components/ui/sidebar.tsx:30–32,221–232` and `o7studios/owl/components/owl/dashboard/header.tsx:16–28`. |
| Type and page geometry | Both load Geist and Geist Mono. Owl pins dark mode and uses the neutral dark page/card values from the site with a 10% white border. Shop titles use tight semibold `text-2xl` with muted `text-sm` copy. The centered `max-w-7xl` body uses `gap-6` and padding 4 → 6 → 8. See `o7studios/owl/app/layout.tsx:2–29`, `o7studios/owl/app/globals.css:81–99`, `o7studios/shop-admin/app/layout.tsx:2–12` and `o7studios/shop-admin/components/page-header.tsx:17–29`. |
| Density | Shop radii are 8, 10, 12 and 14px, capped at 14px. Cards use `shadow-md`, one ring at 5% foreground or 10% in dark mode, and spacing 6 or 4. Buttons use heights 6/8/9/10, a 3px focus ring and 1px active translation. Inputs use `h-9`. Table heads are `h-12 px-3`, with `p-3` cells. See `o7studios/shop-admin/app/globals.css:96–113`, `o7studios/shop-admin/components/ui/card.tsx:14`, `o7studios/shop-admin/components/ui/button.tsx:6–30`, `o7studios/shop-admin/components/ui/input.tsx:11` and `o7studios/shop-admin/components/ui/table.tsx:54–86`. |

**Atoll decision.** Preserve the collapsible navigation, quick search and distinct meanings for chart series and system health. Use a 224px sidebar, 64px rail and 60px bar. Use 8px controls, 12px panels and 16px dialogs on a 4px rhythm. Thin edges separate adjacent work areas. Shadows identify floating surfaces. Start dark and supply a complete light theme.

## Game and editor references

### Silphium

The conversion UI explicitly connects color to work. Cyan `#4FB6C4` means read or analyze, while amber `#E8A33D` means write or act. Ink steps are `#12151A #151920 #171B21 #1B2128 #1F242C`. Rules are `#2A313B` and `#3A434F`. Text, muted and faint are `#DCE1E8 #8A94A3 #5C6674`. Rose `#D96A6A` and lime `#9DC46A` complete the accents. See `o7studios/silphium/apps/web/src/app/globals.css:3–39`.

Crossed 1px white gradients at 1.5% opacity repeat every 8px. Cells have a 1px rule, 2px corners and 5px registration ticks. Archivo pairs with IBM Plex Mono, including 10px uppercase annotations tracked at 0.14em and 13px fields. Focus uses a 2px outline with 2px offset. Reduced motion cuts durations to 0.01ms. See `o7studios/silphium/apps/web/src/app/globals.css:36–39,51–65,75–145`.

**Atoll decision.** Use the 8px grid inside spatial editors and give coordinates a fixed-width face. Leave reading surfaces plain so rows and logs remain easy to track.

### Fox and Panther

Fox uses square corners, a `#060A0F` canvas, blue primary `oklch(0.6493 0.193 251.78)` ≈ `#0090FF`, yellow alert ≈ `#FFE866` and dark-theme destructive ≈ `#CA3636`. Jersey 10 headings run from `text-6xl` down to `text-xl` over Noto Sans body text. The Minecraft Five button layers two 2px borders, a 2px × 2px hard half-black text shadow and a bottom band that collapses on press. See `o7studios/fox/src/app/globals.css:41–55,84–102,128–181`, `o7studios/fox/src/app/layout.tsx:2–20,35–37` and `o7studios/fox/src/components/ui/button.tsx:7–44`.

Panther’s light hero splits copy and imagery equally, uses black-weight `text-5xl` and a 14px Lucide book inside a pill that moves up 2px and scales to 1.02 on hover. The logo is an inline SVG with a 12.7-unit square viewBox and configurable fill. The body declares Arial/Helvetica and the Tailwind radius steps are 4/6/8px. See `o7studios/panther/src/lib/sections/Hero.tsx:3–40`, `o7studios/panther/src/lib/components/Logo.tsx:9–30`, `o7studios/panther/src/app/globals.css:5–19` and `o7studios/panther/tailwind.config.ts:14–26`.

**Atoll decision.** Keep a strong press cue and a simple, recolorable mark. Avoid bevels and scaling in tables or toolbars so nearby targets stay still.

### Cosmetics and Minecraft content

- The 3D canvas supports transparent or explicit backgrounds and caps the pixel ratio at 2. The gizmo distinguishes local/world space and translate/rotate/scale. Default snaps are 1/16 block, 15° and 0.05. Grabbing a handle suspends viewer interaction. See `o7studios/cosmetics-3d/src/studio.ts:78–96,232` and `o7studios/cosmetics-3d/src/editor/gizmo.ts:27–38,197–208`.
- Message rendering has 16 named swatches, including gold `#FFAA00`, aqua `#55FFFF` and light purple `#FF55FF`, with gray/grey aliases. The separate message theme uses `#00CFE6` and `#009AAB`. See `o7studios/cosmetics-3d/src/text/killMessage.ts:24–46`.
- Prize rarity runs common → uncommon → rare → epic → legendary, with muted, emerald, sky, violet and amber labels. Product rarity omits uncommon and adds mythic, with fixed category slots. See `o7studios/shop-admin/lib/lootbox.ts:25–44` and `o7studios/shop-admin/lib/enums.ts:35–51`.

**Atoll decision.** Separate model manipulation from camera movement. Keep controls legible on a solid surface over arbitrary scenes. Preserve raw game colors as content data, with readable labels in Studio. Treat rarity as a named content property independent of server health.

## Hoprift comparison

The newer reference shifts toward plum, yellow and violet. Its declared Studio scheme is dark, with paper `#131219`, surface `#211F2B`, field `#17161F`, line `#403B50`, text `#FAF8FF`, muted `#BBB6CD`, selected `#48356A`, shadow `#0B0A10`, yellow `#FFDC39` and purple `#A885FF`. It names Archivo Black for display. See `hoprift/components/src/studio/theme.css:1–15`.

| Difference | Evidence |
|---|---|
| A 34px dropdown trigger has an 18px radius. The 14px-radius menu casts `0 8px 26px #0006`. A 22px-radius delete dialog combines a 4px × 5px hard shadow and `0 25px 90px #0006`. | `hoprift/components/src/studio/dropdown.css:1–23` · `hoprift/components/src/studio/delete-dialog.css:1–17` |
| Badges use 12px/600 labels, 6px dots and 20px corners. Green is `#89F4C4` on `#203D36`, amber `#FFCF74` on `#473523`, red `#FF9AAF` on `#492836`. Sidebar icons use a custom 64-unit SVG grid with gradient fills. | `hoprift/components/src/primitives/primitives.css:1–40` · `hoprift/components/src/icons/SidebarIcon.tsx:5–20` |
| Rounded chart strokes are 2.5 units, sparklines 1.65. Tabular figures align with 1px dashed guides. Line reveals last 850ms and ring sweeps 900ms inside a no-motion-preference query. | `hoprift/components/src/charts/charts.css:1–28,43–58,247–263` |

**Atoll decision.** Tint the dark surfaces toward plum, give the primary action a pale warm yellow and reserve violet for selection. Pair green, amber, coral and blue with words and soft fills. Keep the aligned chart figures and quiet guides. Reduce the corner sizes and omit repeating chart entrances so a live update reads as a change in value.
