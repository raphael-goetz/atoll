//! Layout for the public sections. The shared Studio sheet supplies the
//! component states, surfaces, focus rings, typefaces and theme.

pub(crate) const CSS: &str = r#"
.site { --layout-bar:72px; --section-space:72px; --reveal-step:50ms; --motion-base:120ms }
.site :is(.wide,.ui-section-container,.wrap) { inline-size:min(1120px,100% - 48px); margin-inline:auto }
@media (width >= 640px) { .site { --section-space:88px } }
@media (width >= 1024px) { .site { --section-space:104px } }
.site :is(.ui-section,.wrap) { padding-block:var(--section-space) }
.site .ui-section-content { gap:56px }
.site :where(section,#load,#main,#status) { scroll-margin-block-start:var(--layout-bar) }
.site .voyage>.ui-section { scroll-margin-block-start:calc(var(--layout-bar) + 32px - var(--section-space)) }
/* From page to page the content fades shortly. The bar is the same on all of
   them and stays. */
html { scrollbar-gutter:stable }
@media (prefers-reduced-motion:no-preference) {
  @view-transition { navigation:auto }
  html:has(a:focus) { scroll-behavior:smooth }
}
::view-transition { pointer-events:none }
::view-transition-group(*) { animation-duration:.14s }
::view-transition-old(site-bar) { display:none }
::view-transition-group(site-bar),::view-transition-new(site-bar) { animation:none }
.site .ui-skip:focus { position:fixed; z-index:12; left:12px; top:12px; padding:12px; background:var(--canvas) }
.site :where(h1,h2,h3,.ui-footer-heading,.ui-stats-band dd) { font:400 3.125rem/1 var(--font-display); color:var(--text); text-wrap:balance }
.site h1 { font-size:5rem; line-height:.9 }
.site :is(h3,.ui-footer-heading) { font-size:1.875rem }
.site .ui-stats-band dd { font-size:5rem }
.site :is(.ui-btn,.ui-game-face,.ui-tag) { font:400 1rem/1.25 var(--font-pixel); text-transform:uppercase; letter-spacing:var(--tracking-label) }
.site .ui-tag { padding:2px 8px }
.site :where(.ui-section-lead,.ui-section-copy,.voyage p,.comparison figcaption) {
  font:400 1.0625rem/1.647 var(--font-body); max-inline-size:46ch; color:var(--muted); text-wrap:pretty
}
.site .ui-section-lead,.site .farewell p { font-weight:500 }
.site .voyage .note { font-size:.875rem; line-height:1.45 }
.site .note a,.site .thanks a { display:inline; color:inherit }
.site .ui-btn { white-space:normal }
.site .ui-game-face { text-shadow:none }
.site input { caret-color:var(--text) }
.site .farewell .ui-btn { min-height:48px; padding-inline:24px }
.site :is(.topbar a,.ui-item-slot,summary,.legend button) { transition:color var(--motion-base),border-color var(--motion-base),background-color var(--motion-base) }
.site :is(#questions,.paintbox) summary:is(:hover,:focus-visible) { color:var(--text); background:var(--raised) }
.site :is(#questions,.paintbox) summary:active,.belt .ui-item-slot:active { background:var(--action-pressed); color:var(--on-action) }
.site .ui-btn-text>span { white-space:normal; overflow:visible }
.site summary { list-style:none; cursor:pointer }
.site summary::-webkit-details-marker { display:none }
.site details[open]>summary svg { transform:rotate(180deg) }
.site details[open]>summary span:first-child,.site details:not([open])>summary span+span { display:none }
.site img { display:block; width:100%; height:auto }
.site pre { white-space:pre-wrap; overflow-wrap:anywhere }
/* What a program works has its place in the first paint, so that nothing moves
   when it arrives. Search and Copy show at once. The controls of the demos
   show when the demos run, and until then the words of the still page. */
.site :is(.live,.tool) { display:flex }
.swap { display:grid }
.swap>* { grid-area:1/1 }
@media screen {
  html:not([data-world=on]) .site .live,[data-world=on] .site .static { visibility:hidden }
  html:not([data-world=on]) .captions .live,[data-world=on] .captions .static { display:none }
}
@media (prefers-reduced-motion:reduce),(scripting:none) { .site .live { display:none } }
[data-world=on] [data-view=map] { touch-action:pan-y pinch-zoom; cursor:grab }
[data-world=on] [data-view=map]:active { cursor:grabbing }

/* Keep navigation centred independently of button width. The bar has the same
   width on every page, wherever the content below begins. */
.brand { display:flex; gap:8px; align-items:center; width:fit-content; color:var(--text) }
.topbar { view-transition-name:site-bar; position:sticky; top:0; z-index:10; background:var(--canvas); container-type:inline-size; container-type:inline-size scroll-state }
@container scroll-state(stuck:top) {
  .topbar .wide::after { content:""; position:absolute; inset:auto 0 0; border-bottom:1px solid var(--border) }
}
.topbar .wide { display:grid; grid-template-columns:1fr auto 1fr; min-height:72px; align-items:center; gap:16px }
.site .topbar .wide { inline-size:min(1280px,100% - 48px) }
.topbar .ui-btn { justify-self:end }
.topbar .links { display:flex; gap:28px }
.topbar .links a { font:600 .875rem/1.4 var(--font-body); color:var(--muted); min-height:44px; text-decoration:none }
.topbar .links a:is(:hover,:focus-visible,[aria-current]) { color:var(--text) }

@container (width < 36em) {
  .topbar .links a:not(:last-child) { display:none }
}
@container (width < 21em) {
  .site .topbar .wide { grid-template-columns:auto minmax(0,1fr) }
  .site .topbar .links { display:none }
  .topbar .ui-btn { max-width:100%; line-height:1 }
}

/* Both the poster and renderer occupy the same reserved box. */
.site :is(.view,.figure) { display:block; overflow:hidden; position:relative; isolation:isolate }
.scene,.desk,.command { position:relative }
.scene .view { aspect-ratio:3/2; border:1px solid var(--border) }
.site :is(.still,canvas) { position:absolute; inset:0; width:100%; height:100%; image-rendering:pixelated; object-fit:cover }
.site :not([data-live])>canvas,.site [data-live] .still { visibility:hidden }
.site .figure { position:absolute; bottom:100%; left:24px; width:calc(var(--w)*2px); height:calc(var(--h)*2px); z-index:2 }
.site .figure .still { object-fit:contain; object-position:bottom }
[data-figure=runner-red] { --w:100; --h:84 }
[data-figure=painter] { --w:100; --h:80 }
[data-figure=helper] { --w:88; --h:76 }
[data-figure=chest] { --w:80; --h:76 }
#dawn .figure { --w:96; --h:64; left:auto; right:max(24px,50% - 536px); bottom:-48px }
.scene .figure { width:calc(var(--w)*1px); height:calc(var(--h)*1px) }

/* The first picture crosses the viewport, fading into the title. */
.opening { display:flex; flex-direction:column; min-height:calc(clamp(640px,100svh,1100px) - var(--layout-bar)) }
.intro { text-align:center; position:relative; z-index:2; padding-top:clamp(8px,25svh - 184px,96px) }
.intro h1 { text-wrap:initial }
.site .welcome .note { max-inline-size:none; text-wrap:balance }
.intro .promise { display:block }
.welcome .note a { white-space:nowrap }
.welcome { display:grid; justify-items:center; gap:16px; margin-top:16px }
.site .welcome p:first-child { font:var(--type-lead); font-weight:500; max-width:46ch; text-wrap:balance }
.welcome .actions,.tools,.choices,.publish,.rule,.score { display:flex; flex-wrap:wrap; align-items:center; gap:12px }
.welcome .actions { justify-content:center; gap:16px }
.welcome .ui-btn { min-width:152px; min-height:52px }
.site .welcome .ui-game-frame { --game-depth:4px; min-height:56px }
.stage { position:relative; flex:1 0 240px; margin-top:-44px }
.site .stage .hero { position:absolute; inset:auto 0 0; height:min(100%,var(--sky,570px)); mask-image:linear-gradient(transparent 6%,var(--canvas) 18% 84%,transparent) }
.playback { grid-area:2/3; justify-self:end; display:flex; gap:8px }
.site .playback .ui-btn { min-width:44px; min-height:44px }
.selector :is(.playback button,.captions a):focus-visible { outline:2px solid var(--focus); outline-offset:3px }
.site [aria-pressed=false] .waves,.site [aria-pressed=true] .mute { display:none }
.selector {
  position:absolute; inset:auto 0 6px; width:min(1120px,100% - 48px); margin:auto;
  display:grid; grid-template-columns:minmax(112px,1fr) auto minmax(112px,1fr);
  place-items:center; text-align:center; row-gap:8px
}
.site .belt { grid-column:1/-1; display:flex; background:var(--scrim); padding:4px; width:min(368px,100%) }
.captions { grid-area:2/2; min-width:0 }
.belt .ui-item-slot { --slot-size:60px; flex:1; aspect-ratio:1; height:auto; background:var(--scrim); border-color:var(--edge) }
.belt :is(input,button) { position:absolute; inset:0; width:100%; height:100%; margin:0; opacity:0; cursor:pointer; pointer-events:auto }
.site .item { pointer-events:none; width:32px; height:32px; position:relative }
.belt .ui-item-slot:hover { background:var(--raised); border-color:var(--text) }
[data-world=on] .belt :has([aria-pressed=true]),html:not([data-world=on]) .belt :has(:checked) {
  z-index:1; outline:4px solid var(--text); outline-offset:-2px; background:var(--raised)
}
.belt .ui-item-slot:focus-within { outline:2px solid var(--focus)!important; outline-offset:4px!important; z-index:2 }
.captions strong { position:absolute; inset:auto 0 calc(100% + 8px); font:400 1.875rem/1 var(--font-display); color:var(--text); text-shadow:3px 3px var(--canvas) }
.site .captions a { display:flex; gap:8px; align-items:center; min-height:44px; padding:0 12px; background:var(--scrim); color:var(--text); font-size:.875rem; text-decoration:none }
.captions a:hover { text-decoration:underline }
[data-picture]:not([data-picture=title]),[data-caption]:not(:first-child) { display:none }
@supports selector(:has(input:checked)) {
  .site [data-picture],.site [data-caption] { display:none }
}
@media (height < 1020px) { .stage { --sky:480px } }
@media (height < 900px) {
  .stage { --sky:450px }
  .intro { padding-top:16px }
  .welcome { margin-top:12px; gap:12px }
}
@media (height < 850px) { .stage { --sky:420px } }
@media (height < 780px) {
  .stage { --sky:360px }
  .intro { padding-top:8px }
  .welcome { margin-top:8px; gap:8px }
}

@media (height < 710px) {
  .stage { --sky:300px }
  .site h1 { font-size:4.375rem }
}

/* Alternating editorial rows share an edge with the header and footer. */
.site .pair { --row-gap:80px; display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); align-items:center; gap:var(--row-gap) }
/* Let the words size each row, keeping the picture between 3:2 and square. */
@media (width > 48rem) {
  .pair>:is(.scene,.easel) {
    --half:calc((100cqi - var(--row-gap))/2);
    height:100%; min-height:calc(var(--half)*2/3); max-height:var(--half)
  }
  .pair .view { position:absolute; inset:0; aspect-ratio:auto }
  .easel { display:flex; flex-direction:column }
  .easel .scene { flex:1 }
}
.site .ui-section-header { gap:16px }
.site .ui-section-lead { margin-top:4px }
.ui-section-header[data-centered=true] .ui-section-lead { text-wrap:balance }
.site .story { gap:28px }
.story,.stack { display:grid; grid-template-columns:minmax(0,1fr); gap:20px; align-content:center }
.flip>.scene,.workbench>.story { order:-1 }
.site .intro-copy { margin-top:-8px }
.site .ui-feature-grid { grid-template-columns:repeat(4,minmax(0,1fr)); margin-top:32px }
.site .ui-feature-grid .ui-icon { margin:0 }
.desk .figure { width:88px; height:76px }
.site .ui-bento-card:not(article) { padding:24px; gap:16px }
.site .ui-bento-card.terminal { padding:0; gap:0 }
.site .terminal .ui-pane-bar { padding:8px 16px; min-height:56px; color:var(--muted) }
.terminal pre { padding:16px; font:var(--type-code); overflow-x:auto }
.terminal code { display:inline-block; max-width:100% }
.terminal :is(code,samp) { font:inherit }
/* The two values in the startup message begin in column 14. Keep indentation
   in the layout so copying the text does not add spaces or line breaks. */
.terminal :is(.endpoint,.clone) { display:inline-block; vertical-align:top; width:100%; padding-left:var(--indent); text-indent:calc(-1 * var(--indent)) }
.endpoint { --indent:13ch }
.clone { --indent:2ch }
.terminal :is(.endpoint,.clone)>span { display:inline-block; max-width:100%; vertical-align:top; text-indent:0 }
.clone>span { white-space:pre }
.terminal [data-copy-status] { margin-left:auto; font-size:.875rem }
.terminal samp { color:var(--muted) }
@media screen and (prefers-reduced-motion:no-preference) {
  .terminal [data-reveal=enter] code { animation:type-command .5s steps(10) }
  .terminal [data-reveal=enter] samp { opacity:0 }
  @keyframes type-command { from { clip-path:inset(0 100% 0 0) } to { clip-path:inset(0) } }
}
.site .choices { flex-wrap:wrap; align-items:stretch }
.template { flex:1 1 4.5rem; position:relative; isolation:isolate; display:grid; justify-items:center; gap:8px;
  padding:12px 4px; font:400 1rem/1.25 var(--font-pixel); text-transform:uppercase }
.site .template .ui-btn { position:absolute; inset:0; width:100%; height:100%; z-index:-1 }
.site .template:has([aria-pressed=true]) .ui-btn { background:var(--raised); border-color:var(--text) }
.template span { pointer-events:none }
.demo { flex-direction:column; gap:16px }
.site .rule { display:none; justify-content:space-between }
.game:has([data-say="arena:game=0"][aria-pressed=true]) .target,
.game:has([data-say="arena:game=1"][aria-pressed=true]) .rounds,
.game:has([data-say="arena:game=2"][aria-pressed=true]) .runs { display:flex }
.rule .ui-field { width:100%; flex-flow:row wrap; gap:12px; align-items:center; justify-content:space-between }
.rule .ui-number { flex-wrap:nowrap; width:176px }
.rule input { text-align:center }
.rule .ui-btn:first-of-type { order:-1 }
.site .map-tools .ui-btn { min-width:44px; height:44px; padding:0 }
.site .publish,.site .score { justify-content:space-between; border-top:1px solid var(--border); padding-top:16px }
.site [data-bot-status] { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%) }
.game b { font-weight:600 }
.publish ul { margin:4px 0 0; padding:0; color:var(--muted) }
.publish li { display:flex; align-items:center; gap:8px; font-size:.875rem; line-height:1.5 }
.publish svg { border:1px solid var(--edge); color:transparent; width:16px; height:16px }
.publish [data-value="1"] li:first-child svg,.publish [data-value="2"] li:not(:last-child) svg,
.publish [data-value="3"] svg { border:0; color:var(--text) }
.score { font-variant-numeric:tabular-nums }
.score span { color:var(--muted) }

/* Painting and camera controls */
.key-help { display:none }
.easel:has([data-paint]:focus-visible) .key-help { display:block }
.site [data-paint] { position:absolute; z-index:2; touch-action:none; cursor:crosshair; background:transparent; min-width:0; min-height:0 }
.site .held { justify-content:center; text-align:center; min-height:44px; margin:12px auto 0; align-items:center; flex-wrap:wrap; gap:4px 12px; font-size:.875rem }
.held strong { color:var(--text) }
.paintbox .swatches { display:grid; grid-template-columns:repeat(7,minmax(0,1fr)); gap:4px }
.swatches label { display:grid; place-items:center; background:var(--paint); position:relative; height:44px; border:1px solid var(--card-edge) }
.swatches input { position:absolute; width:100%; height:100%; margin:0; inset:0; opacity:0; cursor:pointer }
.swatches label:is(:hover,:has(:checked)) { outline:2px solid var(--text); z-index:1 }
.swatches label:has(:focus-visible) { outline:2px solid var(--focus); outline-offset:4px; z-index:2 }
.swatches label:has(:checked) span::after { content:""; display:block; margin:auto; width:8px; height:8px; background:var(--text); border:2px solid var(--canvas) }
.swatches label:last-child { grid-column:span 2; background:var(--raised) }
.swatches :nth-child(1) { --paint:#FFF7E3 }
.swatches :nth-child(2) { --paint:#FAD65C }
.swatches :nth-child(3) { --paint:#E66530 }
.swatches :nth-child(4) { --paint:#FF3346 }
.swatches :nth-child(5) { --paint:#EE5392 }
.swatches :nth-child(6) { --paint:#B166E3 }
.swatches :nth-child(7) { --paint:#463ED8 }
.swatches :nth-child(8) { --paint:#3385FF }
.swatches :nth-child(9) { --paint:#39EBEE }
.swatches :nth-child(10) { --paint:#47C38F }
.swatches :nth-child(11) { --paint:#ADCE24 }
.swatches :nth-child(12) { --paint:#21055C }

.site .paintbox .tools { gap:8px }
.tools .ui-btn { flex:auto; min-height:44px }
.site :is(.paintbox,#questions) summary { display:flex; align-items:center; gap:8px; min-height:44px; justify-content:space-between }
.map-tools { flex-direction:row; align-items:center }
.map-tools .ui-field { flex:1; text-align:center }
.map-tools .ui-slider { --slider-low:0; --slider-high:0 }

/* Studio's example network */
.site .ui-bento-grid { grid-auto-rows:auto; gap:24px }
.site .ui-bento-content { flex:auto; margin:0 }
.desk .ui-section-copy:empty { display:none }
.desk .ui-bento-content>div { display:flex; flex:1; flex-direction:column; gap:12px; width:100% }
.desk .entry { display:flex; align-items:center; flex-wrap:wrap; gap:8px; min-height:40px; border-bottom:1px solid var(--border) }
.desk .servers>.entry { flex:1 }
.desk .entry>span:last-child { margin-left:auto; color:var(--muted) }
.servers .entry strong { width:28% }
.desk .ui-status-pill { display:flex; gap:4px; align-items:center }
.desk .ui-avatar { display:grid; place-items:center; width:28px; height:28px; background:var(--raised) }
.search .ui-field { width:100% }
.search label { position:absolute; clip-path:inset(50%); width:1px; height:1px }
.players .entry { min-height:44px }
[data-search-status] { min-height:28px; align-items:center }
.desk blockquote { border-left:1px solid var(--edge); padding-left:16px; margin:0 }
.desk details { margin-top:auto; display:flex; flex-direction:column-reverse; align-items:start; gap:12px }
.desk summary { min-height:44px }
.desk .servers { min-height:252px }
.desk .servers details { align-items:stretch }
.desk .servers summary { align-self:start }
.desk :is(.help,.report)>p,.desk blockquote,.desk details p,.desk .backups>p { min-height:56px }
.desk :is(.help,.report):has([open]) blockquote,.desk .backups:has([open])>p { display:none }
.desk .backups .ui-field-inline { min-height:56px }
.chat details p { margin-top:12px }
.desk .ui-field-inline { display:flex; align-items:center; gap:12px }
.desk .ui-field-inline label { cursor:pointer; display:flex; align-items:center; min-height:44px; font:var(--type-body) }
.backups:has(:checked) .stopped,.backups:not(:has(:checked)) .scheduled { display:none }
.studio-shot { margin-top:32px }
.studio-shot figcaption { margin-bottom:12px; color:var(--muted) }
.site .studio-shot .ui-media-frame { aspect-ratio:1440/476 }
.studio-shot a { width:100% }
.studio-shot a:hover { outline:1px solid var(--card-edge-hover) }
/* The same picture, large. A phone moves it sideways. */
html:has(.shot[open]) { overflow:hidden }
.shot { width:1476px; margin:auto; padding:16px; border:2px solid var(--card-edge); background:var(--card); color:var(--text) }
.shot::backdrop { background:var(--scrim) }
.shot>:first-child { display:flex; align-items:center; justify-content:space-between; gap:16px; margin-bottom:16px }
.shot>:last-child { overflow:auto; overscroll-behavior:contain }
.shot img { min-width:960px }
.site .chat strong { display:block; color:var(--text) }
.chat .ask { text-align:right; align-self:end }
.chat .plan { display:flex; align-items:center; gap:16px; padding:16px; background:var(--raised) }

/* Figures and comparison */
.site .ui-stats-band { padding-block:0; margin-bottom:32px }
.site .ui-stats-band .ui-section-container { width:100% }
.site .ui-stats-band dl { gap:24px; text-align:start; grid-template-columns:repeat(3,minmax(0,1fr)) }
.comparison { align-self:start }
.comparison dl { display:grid; gap:16px }
.comparison dl div { display:grid; grid-template-columns:1fr auto; align-items:center; gap:8px 12px }
.comparison dd { font:400 1.875rem/1 var(--font-display) }
.comparison a { gap:8px; justify-self:start; color:var(--text) }
.meter { grid-column:1/-1; background:var(--card); height:16px }
.meter span { display:block; height:100%; background:var(--series-2) }
.meter.paper span { background:var(--edge) }
.legend { display:grid; gap:24px; grid-template-columns:repeat(3,minmax(0,1fr)) }
.legend ul { margin:0; padding-left:16px; list-style:square }
.legend li,.legend button { font:var(--type-body); color:var(--muted) }
.legend button { position:absolute; inset:4px 0; align-items:center; white-space:normal; overflow-wrap:anywhere; text-align:left }
.legend button:is(:hover,:focus-visible) { text-decoration:underline; color:var(--text) }
.legend li { position:relative; padding-block:4px }
.site #chart .note { margin-bottom:-36px }
.legend .view { height:100%; aspect-ratio:13/11; width:100% }

/* Build instructions and closing band */
.source { max-width:760px; width:100%; margin:auto }
.source>p,.site .thanks { justify-self:center; text-align:center }
.site .command { margin-top:36px }
.command .figure { width:80px; height:76px }
.command pre { user-select:all }
.command code { width:100% }
#questions .pair { align-items:start }
#questions details { border-bottom:1px solid var(--border) }
#questions summary { padding-block:16px; font-size:1.0625rem }
#questions details p { margin-bottom:20px }
.site .thanks { margin-top:16px }
.site #dawn { min-height:390px; padding:80px 24px }
#dawn .scene { position:absolute; inset:0; z-index:-1; filter:brightness(.38) }
#dawn .scene::after { content:""; position:absolute; inset:0; background:radial-gradient(ellipse at center,var(--scrim),transparent 64%) }
#dawn .hero { border:0; height:100%; width:100%; aspect-ratio:auto }
.farewell { display:grid; justify-items:center; text-align:center; gap:20px }
.site .farewell p { color:var(--text); text-wrap:balance }
.shore { position:relative; overflow:hidden; isolation:isolate; background:var(--canvas) }
.site .ui-footer { font-size:1rem; line-height:1.5; background:none; padding-block:80px 48px }
.site .sea-still { position:absolute; inset:auto 0 0; object-fit:cover; object-position:bottom; height:240%; z-index:-1; image-rendering:pixelated;
  filter:brightness(.15); mask-image:linear-gradient(transparent 86%,var(--canvas)) }
.legal-links { display:grid }
.legal-links a { gap:.26em }
.ui-footer-legal,.legal-links a { color:var(--muted) }
.site .notice h2 { margin-bottom:20px }
.site .wrap { color:var(--muted); font:400 1.0625rem/1.647 var(--font-body); padding-top:56px }
.site .wrap p { max-width:46ch }
.site :is(.notice,.press) p+p { margin-top:16px }
.site .wrap a { color:var(--text) }
.site .scenery { width:min(1120px,100%); margin:auto; aspect-ratio:16/5; object-fit:cover; object-position:50% 36%; image-rendering:pixelated; mask-image:linear-gradient(transparent,var(--canvas) 12% 84%,transparent) }
/* With scripting disabled, browsers fetch even offscreen lazy images.
   Save the body-font request there. The offline handout embeds the font. */
@media (scripting:none) {
  @font-face { font-family:"Local Noto Sans"; src:local("Noto Sans") }
  html:has(link[rel=stylesheet]) { --font-body:"Local Noto Sans",system-ui,sans-serif }
  .site .tool { display:none }
}

@media (width < 64rem) {
  .site .pair { --row-gap:32px }
  .site .ui-feature-grid { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .site .legend { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .legend .scene { grid-column:1/-1; width:min(440px,100%); margin:auto }
  .topbar .links { gap:16px }
  .topbar :is(.brand,.links a) { min-width:44px; min-height:44px; justify-content:center }
  .site h1 { font-size:4.375rem }
}
/* The skiff sails beside the belt on small laptops and above it on the
   narrower crops. Reserve room below the water without shrinking the art. */
@media (48rem < width < 72rem) { .site .belt { width:320px } }
@media (width <= 48rem) {
  .site h1 { font-size:3.125rem; line-height:.96 }
  .site h2 { font-size:2.5rem }
  .site .ui-stats-band dd { font-size:3.125rem }
  .topbar .links,.site .figure { display:none }
  .topbar .wide { grid-template-columns:1fr auto; gap:8px }
  .stage { --sky:300px; margin-top:-20px; flex-basis:204px }
  .stage { --clearance:136px; margin-bottom:var(--clearance) }
  .selector { bottom:calc(6px - var(--clearance)) }
  .intro { margin-block:auto }
  @media (height >= 800px) { .stage { --sky:360px; flex:0 0 var(--sky) } }
  @media (height >= 960px) { .stage { --sky:480px } }
  .intro { padding-top:28px }
  .welcome { margin-top:16px; gap:16px }
  .site .welcome p:first-child { font-size:1.0625rem; line-height:1.65 }
  .welcome .actions { gap:8px }
  .welcome .ui-btn { min-width:0; padding-inline:12px }
  .welcome .ui-game-frame { padding-inline:0 }
  .site .pair,.site .legend { grid-template-columns:minmax(0,1fr); gap:24px }
  .pair>.story { display:contents }
  .pair>.story>.ui-reveal { order:-3 }
  .intro-copy { order:-2 }
  .pair>.scene,.pair>.easel { order:-1 }
  .site .legend .scene,.site #chart .live { display:none }
  .site #chart .static { visibility:visible }
}
/* Text zoom can leave a wide viewport with space for only one window. */
@container ui-section (width <= 48em) {
  .site .ui-bento-grid { grid-template-columns:minmax(0,1fr) }
  .site .ui-bento-card[data-wide] { grid-column:1 }
}
@media (width < 40rem) {
  .selector { width:calc(100% - 16px); grid-template-columns:52px minmax(0,1fr) 52px }
  .stage { --clearance:60px }
  .playback { display:contents }
  .pause { grid-area:2/1; justify-self:start }
  .sound { grid-area:2/3; justify-self:end }
  .site .captions a { padding-inline:4px; justify-content:center }
}
@media (height < 760px) and (width <= 48rem) {
  .intro { padding-top:8px }
  .welcome { margin-top:8px; gap:8px }
  .site .welcome p:first-child { font-size:1rem; line-height:1.5 }
  .site .intro h1 { font-size:2.5rem }
}
@media (width <= 30rem) {
  .terminal pre { padding:12px; font-size:clamp(.75rem,3.33vw,.875rem) }
  .site .intro h1 { margin-inline:-8px; font-size:2.5rem; letter-spacing:-.04rem }
  .intro .promise { font-size:3.125rem }
  @media (height >= 760px) { .intro .welcome { margin-top:24px; gap:20px } }
  .site :is(.ui-bento-content,.ui-bento-card:not(article)) { padding:16px }
  .publish,.score { flex-direction:column; align-items:start }
  .site .swatches { grid-template-columns:repeat(5,minmax(0,1fr)) }
  .swatches label:last-child { grid-column:span 3 }
  .site .ui-feature-grid { grid-template-columns:minmax(0,1fr) }
  .site .ui-stats-band dl { gap:16px; grid-template-columns:minmax(0,1fr) }
  .topbar .brand svg:first-child { display:none }
  .topbar .ui-btn { min-height:44px; padding-inline:6px }
}
@media (width < 23.75rem) {
  .site .intro h1 { font-size:1.875rem }
  .intro .promise { font-size:2.5rem }
}
@media (width < 22rem) {
  .site h1 { font-size:2.5rem }
  .welcome .ui-btn,.welcome .ui-game-face { --control-padding:8px; min-height:44px }
  .welcome .explore { padding-inline:4px; gap:4px }
  .site .choices { gap:8px }
}
@media print {
  .site,.site * { background:Canvas!important; color:CanvasText!important }
  .site :is(.topbar,.live,.tool,.belt,.figure,.ui-skip,.playback,canvas,.sea-still) { display:none!important }
  .site [data-live] .still { visibility:visible }
  .site { --section-space:24px }
  .site .meter span { background:currentColor!important; print-color-adjust:exact }
  .site details::details-content { content-visibility:visible }
  .site details:not([open])>p { display:block }
  .site :is(details,figure,pre,.scene,.ui-bento-card) { break-inside:avoid }
}
"#;
