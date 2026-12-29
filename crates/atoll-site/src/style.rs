//! All type and interaction stays in HTML, including in the portable edition.
//! On a moving background every glyph has a hard edge or an opaque backing.

pub(crate) const CSS: &str = r#"
.site {
  --night:#080641; --ink:#21055C; --ocean: #080754; --sea:#2F1274;
  --foam:#FFF7E3; --sun:#FAD65C; --ice:#A2F2FF; --lavender:#DEAFF3;
  --canvas:var(--night); --text:var(--foam); --muted:var(--lavender);
  --accent:var(--ice); --border:#594DA2; --focus:var(--sun);
  --gutter:clamp(1.25rem,5vw,7.5rem); --air:clamp(3rem,7vw,7rem);
  --copy:clamp(1rem,1.35vw,1.375rem);
  --shade:0 6px var(--ink), 3px 6px var(--ink), -3px 3px var(--ink),
    3px 0 var(--ink), -3px 0 var(--ink), 0 -3px var(--ink);
  isolation:isolate; color:var(--text); background:var(--canvas)
}
.site :is(a,button,summary,input) { transition:none; scroll-margin-block:12svh }
.site :focus-visible { outline:3px solid var(--sun); outline-offset:3px; box-shadow:0 0 0 8px var(--night) }
.site .ui-skip:focus { position:fixed; z-index:12; inset:12px auto auto 12px; background:var(--night); padding:12px }
.site img { display:block; width:100%; height:auto }
.site p { font:400 var(--copy)/1.5 var(--font-body); text-wrap:pretty; max-width:56ch }
.site p+p { margin-top:1rem }
.site .note { font-size:clamp(.875rem,1.05vw,1.0625rem); line-height:1.55 }
.site :is(h1,h2,h3) { font:400 clamp(3rem,6.6vw,7.5rem)/.87 var(--font-display); letter-spacing:-.01em; text-wrap:balance }
.site h3 { font-size:clamp(2rem,4.2vw,4rem) }
.site :is(.wrap,.wide) { margin-inline:auto; width:min(100% - var(--gutter)*2,90rem) }
.site .wrap { max-width:72rem; padding-block:var(--air) }
.site .brand { display:flex; align-items:center; gap:12px; color:var(--text); width:fit-content }
.site .brand .ui-mark { color:var(--sun) }
.site :is(.actions,.tools,.choices) { display:flex; flex-wrap:wrap; align-items:center; gap:12px }
.site .key,.site .ui-game-frame {
  --face:var(--sea); --rim:#8E7CEE; --base:var(--ink);
  font:400 1.65rem/1 var(--font-display); color:var(--foam);
  display:inline-flex; align-items:center; justify-content:center; gap:.4em;
  min-height:44px; padding:.25em .6em; border:2px solid var(--night);
  box-shadow:inset 0 0 0 2px var(--rim),0 4px var(--base),0 6px var(--night);
  background:var(--face); text-shadow:2px 2px var(--night);
  text-decoration:none; text-align:center; white-space:normal; overflow-wrap:anywhere
}
.site .key.action,.site .ui-game-frame { --face:#0A59BA; --rim:var(--ice); --base:#032478 }
.site .key[aria-pressed=true] { --face:var(--sun); --base:#B9774F; --rim:#FCEAA3; color:var(--ink); text-shadow:none }
.site :is(.key,.ui-game-frame):hover { --rim:var(--foam); outline:2px solid var(--sun) }
.site :is(.key,.ui-game-frame):active { box-shadow:inset 0 3px var(--night),inset 0 0 0 2px var(--rim) }
.site :is(.key,.ui-game-frame):focus-visible { outline:3px solid var(--sun); outline-offset:5px }
.site .actions :is(.key,.ui-game-frame) { font-size:clamp(1.625rem,2.1vw,2.125rem); min-height:56px; padding-inline:.75em }
.site .ui-game-face { font:inherit; border:0; background:none; padding:0; color:inherit; text-shadow:inherit }
.site .ui-btn-text > span { overflow:visible; white-space:normal }
.site summary { list-style:none; display:flex; align-items:center; gap:.5rem }
.site summary::-webkit-details-marker { display:none }
.site details[open] > summary svg { transform:rotate(180deg) }

/* Keep scenery in the flow until the program has painted. */
#world { position:fixed; inset:0; width:100%; height:100lvh; pointer-events:none; opacity:0; image-rendering:pixelated; z-index:-1 }
.site [data-scene] { position:relative; isolation:isolate; display:flow-root; scroll-margin-block-start:0 }
.site .still { display:block; position:sticky; top:0; z-index:-1; height:100svh; margin-bottom:-100svh; pointer-events:none; background:var(--night) }
.site .still img { height:100%; object-fit:cover; image-rendering:pixelated }
.site .words {
  position:sticky; top:0; min-height:100svh; padding:clamp(2rem,5svh,5rem) var(--gutter);
  display:flex; flex-direction:column; align-items:flex-start; gap:clamp(1rem,2.8svh,2rem);
  pointer-events:none
}
.site .words > * { pointer-events:auto; max-width:100% }
.site .port { justify-content:center; width:52%; padding-right:1rem }
.site .overhead { text-align:center; align-items:center; gap:1rem }
.site .overhead h2 span { display:inline-block }
.site .overhead :is(h2,h3) { font-size:clamp(2.5rem,min(6vw,10svh),7rem) }
.site :is(.words,.gallery,.preview) :is(h1,h2,h3) { text-shadow:var(--shade) }
.site .port :is(h2,h3) span,.site h1 span { display:block }
.site .words :is(h2,h3) span+span,.site .promise { color:var(--sun) }
.site .panel,.site .ribbon {
  background:var(--ocean); color:var(--foam);
  box-shadow:0 4px var(--ocean),0 -4px var(--ocean),4px 0 var(--ocean),-4px 0 var(--ocean),0 8px var(--ink);
  padding:clamp(1rem,1.65vw,1.75rem)
}
.site .ribbon { padding:.45rem 1rem; width:fit-content; max-width:min(100%,56ch) }
.site .overhead .ribbon { max-width:min(100%,76ch) }
.site .live,.site [data-paint] { display:none }
@media screen and (prefers-reduced-motion:no-preference) {
  [data-world=on] #world { opacity:1 }
  [data-world=on] .site .still,[data-world=on] .site .static { display:none }
  [data-world=on] .site .live { display:flex }
  [data-scene] { min-height:calc(var(--screens) * 100svh) }
  .site .talk { min-height:360svh }
  .site :is(.load,.comparison) { min-height:180svh }
  [data-world=on] #map { touch-action:pan-y pinch-zoom }
  [data-world=on] [data-now=workshop] [data-paint] { display:block; position:fixed; touch-action:none; cursor:crosshair }
}

@media (scripting:none) {
  .site [data-scene],.site .passage { min-height:0 }
}

/* Nine lamps. The hit targets meet, the lights do not. */
.site .gauge { position:fixed; z-index:5; right:1.3vw; top:50%; transform:translateY(-50%) }
.site .gauge a { position:relative; display:grid; place-items:center; height:clamp(2rem,4.5svh,3.25rem); width:40px }
.site .gauge a::before { content:""; position:absolute; width:4px; background:var(--ink); inset-block:0; z-index:-1 }
.site .gauge a:first-child::before { top:50% }
.site .gauge a:last-child::before { bottom:50% }
.site .gauge a::after {
  content:""; width:12px; height:12px; border:2px solid var(--lavender);
  background:var(--lit,var(--ink)); box-shadow:0 0 0 3px var(--ink)
}
.site .gauge a span { position:absolute; right:100%; white-space:nowrap; padding:.4rem .8rem; color:var(--foam); background:var(--night); clip-path:inset(50%) }
.site .gauge a:is(:hover,:focus-visible) span { clip-path:none }
.site .gauge a:is(:hover,:focus-visible)::after { border-color:var(--sun) }
.site .sound,.site .pause { position:fixed; z-index:5; top:1.5rem; right:2vw; min-width:44px; padding:6px; font-size:1rem }
.site .pause { right:calc(2vw + 54px) }
.site [aria-pressed=false] .waves,.site [aria-pressed=true] .mute { display:none }

/* Sunset and the first boot */
.site .opening { padding-top:4svh; gap:3svh }
.site h1 { font-size:clamp(3.125rem,min(7.85vw,10.8svh),8.5rem); line-height:.83 }
.site .opening .brand { filter:drop-shadow(3px 3px var(--ink)) }
.site .welcome { margin-top:auto; width:min(36rem,44vw); display:grid; gap:1.15rem }
.site .welcome p:first-child { font-weight:500; line-height:1.45 }
.site .welcome .note { color:var(--lavender) }
.site .terminal { padding:0; width:fit-content; background:#0A0920; border:3px solid #8E7CEE }
.terminal .bar { background:var(--sea); display:flex; align-items:center; gap:8px; padding:.6rem 1rem; font-weight:600 }
.terminal .bar::after { content:""; margin-left:auto; background:var(--sun); width:10px; height:10px; box-shadow:-16px 0 var(--ice),-32px 0 var(--lavender) }
.site pre { white-space:pre-wrap; overflow-wrap:anywhere; padding:clamp(.875rem,1.5vw,2rem) }
.site :is(pre,code,samp) { font:clamp(.875rem,1.23vw,1.15rem)/1.55 ui-monospace,monospace }
.site .terminal pre span,.site .terminal code { color:var(--ice) }
.site .terminal code { display:inline-block; position:relative; font-weight:700 }
.terminal code::after { content:""; position:absolute; width:.65ch; height:1em; top:.25em; background:var(--ice); margin-left:.3ch }
.site .terminal samp { color:var(--foam) }

/* The play space between the top line and the controls belongs to the canvas. */
.site :is(.game,.map-tools) { margin-top:auto; flex-wrap:wrap; align-items:center; justify-content:center; gap:.75rem 1.25rem; padding:1rem 1.25rem }
.site .game .key { font-size:1.5rem }
.game .rule { display:none; align-items:center; gap:.625rem; font-weight:600 }
.game:has([data-say="arena:game=0"][aria-pressed=true]) .target,
.game:has([data-say="arena:game=1"][aria-pressed=true]) .rounds,
.game:has([data-say="arena:game=2"][aria-pressed=true]) .runs { display:flex }
.game input { width:5em; padding:6px; background:var(--night); border:2px solid var(--ice); color:var(--foam); text-align:center }
.game .score { display:flex; flex-wrap:wrap; justify-content:center; width:100%; gap:.4rem 1rem; align-items:center; line-height:1.4; font-variant-numeric:tabular-nums }
.score strong { color:var(--sun) }
.score span:last-child { color:var(--lavender) }
.map-tools label { display:flex; align-items:center; flex-wrap:wrap; justify-content:center; gap:.75rem; font-weight:600 }
.map-tools input { width:min(25vw,24rem); accent-color:var(--sun); cursor:pointer }
.site .paintbox { align-self:flex-start; margin-block:auto; margin-left:-2.5vw; width:min(20vw,19rem); flex-direction:column; gap:.8rem; padding:1rem; background:#30074F }
.site .paintbox p { font:400 1.65rem/1 var(--font-display) }
.site .paintbox .held { color:var(--sun); font:500 .9rem/1.4 var(--font-body) }
.site .paintbox .held:empty { display:none }
.paintbox .swatches { display:grid; grid-template-columns:repeat(4,1fr); gap:5px }
.site .swatches button { background:var(--paint); position:relative; height:2.4rem; border:2px solid var(--lavender); box-shadow:inset 0 -4px #21055C }
.swatches button:is(:hover,[aria-pressed=true]) { outline:3px solid var(--foam); outline-offset:0 }
.swatches [aria-pressed=true] span::after { content:""; display:block; margin:auto; width:9px; height:9px; background:var(--foam); box-shadow:0 0 0 3px var(--night) }
.site .swatches button:last-child { grid-column:1/-1; height:auto }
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
.site .paintbox .tools { gap:8px 4px }
.site .paintbox .key { flex:auto; font-size:1.325rem; padding:.25em .4em; min-height:36px }
.site .paintbox summary { justify-content:center }

/* Lighthouse and Studio */
.site .chat { background:var(--sea); width:min(100%,36rem); display:grid; gap:1rem }
.site .chat p { font-size:clamp(1rem,1.3vw,1.25rem); margin:0 }
.chat strong { display:block; color:var(--sun); font:400 1.875rem/1 var(--font-display); margin-bottom:.25rem }
.chat .ask { text-align:right; padding-left:1rem }
.chat .ask strong { color:var(--ice) }
.chat details { display:flex; flex-direction:column; align-items:flex-start }
.site .chat details p { padding-top:1.2rem }
.site .gallery { position:relative; padding:5svh var(--gutter) 12svh; text-align:center }
.site .gallery h3 { font-size:clamp(3rem,6.6vw,7.5rem) }
.gallery figure { display:grid; justify-items:center; align-content:center; margin:4svh auto 10svh; gap:1.5rem; width:min(100%,80rem,122svh); min-height:46svh }
.gallery figure:nth-of-type(2) { max-width:60rem }
.gallery figure:nth-of-type(3) { max-width:56rem }
.gallery figure a { display:block; width:100% }
.gallery img { box-shadow:0 0 0 4px var(--lavender),0 0 0 8px var(--ink),0 14px var(--night) }
.gallery figcaption { font-size:var(--copy); font-weight:500 }

/* Below the surface */
.site #deep .port,.site #chart .port { width:41%; padding-left:4vw }
.site #deep :is(h2,h3),.site #chart h2 { font-size:clamp(3rem,5.4vw,6.5rem) }
.site .count { font-size:1.65em }
.site .depth { width:min(100%,34rem) }
.site .depth dl { display:flex; flex-wrap:wrap; gap:1.25rem; margin-block:1rem }
.depth dl div { flex:auto }
.load .depth dl { margin-top:0 }
.load .depth dl div { display:flex; flex-direction:column-reverse }
.load dd { color:var(--ice); font:400 clamp(4.5rem,8vw,9rem)/.87 var(--font-display) }
.depth dt { font-weight:600; font-size:clamp(1rem,1.25vw,1.25rem) }
.comparison .depth dl { display:grid }
.comparison dl div { display:grid; grid-template-columns:1fr auto; align-items:center; gap:.4rem .8rem }
.comparison dd { font:400 clamp(2rem,3vw,3rem)/1 var(--font-display) }
.comparison figcaption { font-size:var(--copy) }
.comparison a { gap:.5rem; margin-top:.75rem; font-weight:600 }
.site .meter { grid-column:1/-1; background:var(--sea); height:1rem }
.site .meter span { display:block; height:100%; background:var(--ice) }
.site .meter.paper span { background:var(--sun) }

/* A chart key with a lantern for each destination. */
.site .legend { width:min(100%,33rem); background:#073D59 }
.site .legend h3 { font-size:clamp(2rem,2.7vw,3rem); color:var(--sun); margin-block:1rem .5rem; text-shadow:none }
.site .legend p,.site .legend li,.site .legend button { font:400 clamp(.9375rem,1.14vw,1.125rem)/1.45 var(--font-body) }
.legend ul { margin:.5rem 0 0; padding:0 0 0 1.25rem; list-style:square }
.legend li::marker { color:var(--ice) }
.legend .later li::marker { color:var(--sun) }
.site .legend button { align-items:center; width:100%; text-align:left; white-space:normal; overflow-wrap:anywhere }
.site .legend button:is(:hover,:focus-visible) { text-decoration:underline; color:var(--sun) }
.site .legend li { padding-block:1px }
.site .keys { display:none }
.site .later p { color:var(--ice) }
@media screen and (orientation:portrait), screen and (max-width:48rem) {
  @supports selector(:has(input:checked)) {
    .site .keys { display:flex; flex-wrap:wrap; gap:.625rem; margin:.75rem 0 }
    .site .keys label { cursor:pointer; padding:.25em .5em; display:flex; align-items:center; min-height:44px; font:400 1.4rem/1 var(--font-display); color:var(--foam); border:2px solid var(--ice) }
    .site .keys label:has(:checked) { color:var(--night); background:var(--sun); border-color:var(--foam) }
    .site .keys label:focus-within { outline:3px solid var(--foam); outline-offset:3px }
    .site .keys input { position:absolute; clip-path:inset(50%); min-width:1px; min-height:1px; width:1px; height:1px }
    .site .legend h3,.legend:has([value=today]:checked) .later,.legend:has([value=later]:checked) .today { display:none }
    .site .today ul { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:0 1.25rem }
  }
}

/* Morning and the shore */
.site #dawn h2 { color:var(--ink); font-size:clamp(4.5rem,9vw,9rem); text-shadow:3px 4px var(--foam) }
.site #dawn .actions { justify-content:center }
.site .ashore,.site .ui-footer { position:relative; background:var(--night) }
.site .ashore .wrap { max-width:52rem }
.ashore h3,.site .notice h2 { margin-bottom:1.25rem }
.site .ashore pre { margin-block:1.5rem; background:var(--ocean); color:var(--ice); border-left:4px solid var(--sun) }
.site .ashore pre code { display:block; user-select:all }
.site #questions,.site .thanks { margin-top:var(--air) }
.site #questions details { border-bottom:2px solid var(--border) }
.site #questions summary { justify-content:space-between; padding-block:1.25rem; font-size:var(--copy) }
.site #questions p { margin-bottom:1.25rem }
.site .ui-footer { border-top:3px solid var(--border) }
.site .ui-footer .wrap { padding-block:3rem }
.site .foot-links { display:flex; align-items:center; flex-wrap:wrap; gap:1rem 1.5rem; margin-bottom:1rem }
.site .foot-links .brand { margin-right:auto }
.site .ui-footer-legal { color:var(--muted); font-size:1rem; max-width:none }
.site .mast,.site .preview { position:relative; isolation:isolate; overflow:hidden }
.site .mast img,.site .preview img { position:absolute; inset:0; height:100%; object-fit:cover; object-position:50% 56%; image-rendering:pixelated; z-index:-1 }
.site .mast .wide { display:flex; justify-content:space-between; gap:1rem; flex-wrap:wrap; padding-block:2rem; min-height:clamp(14rem,30svh,30rem); align-items:flex-start }
.site .mast .brand { padding:12px; background:var(--night) }
.site .mast .key { font-size:1.5rem }
.site .preview { width:1200px; height:630px; padding:36px 56px }
.site .preview h1 { font-size:77px; margin-top:20px }


@media (width < 64rem) {
  .site .port { width:58% }
  .site .welcome { width:min(32rem,56vw) }
  .site #deep .port,.site #chart .port { width:48% }
  .site .paintbox { width:24vw }
  .site .game { gap:.625rem; padding:.75rem }
  .site .game .key { font-size:1.35rem }
}
@media (orientation:portrait),(width < 48rem) {
  .site { --gutter:clamp(1rem,5.5vw,3rem); --copy:1rem;
    --shade:0 4px var(--ink), 2px 4px var(--ink), -2px 2px var(--ink), 2px 0 var(--ink), -2px 0 var(--ink), 0 -2px var(--ink) }
  .site .gauge { display:none }
  .site .sound,.site .pause { top:12px; right:12px }
  .site .pause { right:64px }
  .site .words,.site #deep .port,.site #chart .port {
    width:100%; align-items:center; justify-content:flex-start; padding:clamp(1.25rem,3svh,3rem) var(--gutter); gap:1rem
  }
  .site .opening { align-items:flex-start }
  .site .opening header { margin-bottom:.625rem }
  .site h1 { font-size:clamp(2.875rem,13.3vw,6.5rem); line-height:.86; text-wrap:initial }
  .site .welcome { width:min(100%,36rem); gap:.875rem; padding:1rem; align-self:center }
  .site .actions { gap:.65rem }
  .site .actions :is(.key,.ui-game-frame) { font-size:clamp(1.375rem,5.8vw,1.675rem); min-height:46px; padding:.3em .5em; flex:auto }
  .site .overhead :is(h2,h3),.site .port h2,.site #deep :is(h2,h3),.site #chart h2 {
    font-size:clamp(2.5rem,10vw,5rem); text-align:center
  }
  .site .overhead h2 span { display:block }
  .site .port .ribbon,.site .overhead .ribbon { font-size:.9375rem; text-align:center; line-height:1.4 }
  .site .terminal { width:100% }
  .site .terminal :is(pre,code,samp) { font-size:.8rem; line-height:1.4 }
  .site .terminal pre { padding:.75rem }
  .site .words:not(.opening) { padding-top:4svh }
  [data-world=on] .site .words:not(.opening) { padding-top:4rem }
  .site .choices { gap:6px; justify-content:center }
  .site .game .key { padding:.25em .5em }
  .site .game .rule { font-size:.9rem }
  .site .score { font-size:.8rem; gap:.3rem .6rem }
  .site .map-tools { flex-wrap:nowrap; padding:.75rem; gap:.5rem }
  .map-tools label { gap:0 }
  .map-tools input { width:100% }
  .site .paintbox { width:100%; margin:auto 0 0; gap:.5rem; padding:.625rem }
  .site .paintbox .swatches { grid-template-columns:repeat(7,1fr); gap:4px }
  .site .swatches button:last-child { grid-column:span 2 }
  .site .paintbox p:first-child { font-size:1.25rem }
  .site .paintbox summary { min-height:32px }
  .site .gallery { padding-block:4rem }
  .gallery figure { margin-bottom:18svh }
  .site .chat { gap:.5rem; padding:.875rem }
  .site .chat p { font-size:.9375rem }
  .site .chat strong { font-size:1.5rem }
  .site .depth dl { gap:.75rem }
  .site .load dd { font-size:clamp(3.75rem,15vw,6rem) }
  .site .legend { padding:.875rem }
  .site .legend h3 { margin:.625rem 0 .25rem }
  .site .legend :is(p,button,li) { font-size:.875rem }
  .site .legend ul { margin-block:.25rem }
  .site .mast .wide { gap:.5rem; align-content:flex-start }
}
@media (height < 38rem) {
  .site .gauge { display:none }
  .site .words { position:relative }
}
@media (forced-colors:active) {
  .site :is(.panel,.ribbon,h1,h2,h3) { background:Canvas; color:CanvasText; text-shadow:none }
  .site .meter span { forced-color-adjust:none; background:CanvasText }
  .site .swatches button { forced-color-adjust:none }
  .site :is(button,a,summary) { border:2px solid ButtonText }
}
@media print {
  .site { --copy:11pt; --air:1.5rem; --gutter:0rem; --canvas:white; --text:black; --muted:black }
  .site * { background:none!important; color:black!important; box-shadow:none!important; text-shadow:none!important; position:static!important }
  .site :is(.still,.gauge,.live,.actions,.ui-skip,.mast img,#world,[data-paint]) { display:none!important }
  .site :is(.words,.wrap,.port,.panel,.ribbon,.gallery,.mast .wide),.site #deep .port,.site #chart .port { width:100%; max-width:none; min-height:0; padding:.5rem 0; gap:.5rem; text-align:left; align-items:flex-start }
  .site .voyage :is(h1,h2,h3),.site #dawn h2,.site #deep .count { font-size:26pt; break-after:avoid }
  .site .words :is(h1,h2,h3) span { display:inline }
  .site .gallery figure { width:46%; margin:0 0 1rem; display:inline-grid; break-inside:avoid }
  .site .meter span { background:currentColor!important; print-color-adjust:exact }
  .site details::details-content { content-visibility:visible; display:block }
  .site details:not([open]) > p { display:block }
  .site summary svg { display:none }
  .site :is(details,figure,pre,.depth) { break-inside:avoid }
}

.site .preview { display:flex; align-items:center; background:#080641 }
.site .preview img { inset:0 10px 0 auto; object-fit:contain; width:640px }
.site .preview .brand { margin-bottom:2.5rem }
.site .preview h1 { font-size:84px }
@media (orientation:portrait),(width < 48rem) {
  [data-world=on] .site #deep .port,[data-world=on] .site #chart .port { padding-top:4.5rem }
}

/* Each passage has its own waterline. Use pixels for the travel so a step
   never leaves the lettering halfway between two screen pixels. */
@media screen and (prefers-reduced-motion:no-preference) {
  @supports (animation-timeline:view()) and (animation-range:entry 60% entry 100%) {
    .site { timeline-scope:--title,--raise,--arena,--workshop,--map,--tern,--deep,--chart,--dawn }
    .site:not([data-now]) .gauge a::after {
      animation:light auto linear; animation-timeline:var(--stop);
      animation-range:entry 50% exit 50%
    }
    .passage { view-timeline-name:--passage; --take:--passage }
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) .words:not(:focus-within) > :is(h1,h2,h3) > span {
      max-width:100%;
      animation:emerge auto steps(8) both, submerge auto steps(8) forwards;
      animation-timeline:var(--take);
      animation-range:entry 62% entry 90%,exit 10% exit 38%
    }
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) .words:not(:focus-within) > :is(h1,h2,h3) > span:nth-child(2) {
      animation-range:entry 68% entry 96%,exit 4% exit 32%
    }
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) .words:not(:focus-within) > :is(.panel,.ribbon) {
      animation:unfold auto steps(6) both, fold auto steps(6) forwards;
      animation-timeline:var(--take);
      animation-range:entry 76% entry 100%,exit 0% exit 24%
    }
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) #raise .terminal code {
      animation:type-command auto steps(10) both; animation-timeline:--raise;
      animation-range:contain 0% contain 26%
    }
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) #raise .terminal samp {
      animation:ready auto steps(1) both; animation-timeline:--raise;
      animation-range:contain 26% contain 36%
    }
  }
}
@keyframes light { from,to { background:var(--sun); border-color:var(--foam) } }
@keyframes emerge {
  from { clip-path:inset(0 -10px 100%); transform:translateY(40px) }
  to { clip-path:inset(-10px); transform:translateY(0) }
}
@keyframes submerge {
  from { clip-path:inset(-10px); transform:translateY(0) }
  to { clip-path:inset(0 -10px 100%); transform:translateY(40px) }
}
@keyframes unfold { from { clip-path:inset(50% -12px) } to { clip-path:inset(-12px) } }
@keyframes fold { from { clip-path:inset(-12px) } to { clip-path:inset(50% -12px) } }
@keyframes type-command { from { clip-path:inset(0 100% 0 0) } to { clip-path:inset(0 0 0 0) } }
@keyframes ready { from { visibility:hidden } to { visibility:visible } }

"#;
