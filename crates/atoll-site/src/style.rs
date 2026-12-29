//! One set of windows and controls on top of the Studio foundation.
//! Views keep their aspect ratio with the program, a still image or neither.

pub(crate) const CSS: &str = r#"
.site {
  --night:#0B0B2B; --ink:#07071E; --sea:#17183D; --black:#07071E;
  --foam:#FFF7E3; --sun:#FAD65C; --muted:#BDC6D8; --border:#606598; --paper:#A5ACB9;
  --band:#101032; --canvas:var(--night); --text:var(--foam); --accent:var(--foam); --focus:var(--sun);
  --face:#292C51; --rim:#9298BD; --base:var(--black);
  --gutter:40px; --air:96px; --space:32px; --pad:24px; --px:3px;
  --copy:1.125rem; --shade:0 4px var(--ink), 4px 4px var(--ink);
  --notches:polygon(4px 0,calc(100% - 4px) 0,calc(100% - 4px) 4px,100% 4px,
    100% calc(100% - 4px),calc(100% - 4px) calc(100% - 4px),calc(100% - 4px) 100%,
    4px 100%,4px calc(100% - 4px),0 calc(100% - 4px),0 4px,4px 4px);
  color:var(--text); background:var(--canvas)
}
.site :is(a,button,summary,input) { transition:none; scroll-margin-block:120px 24px }
.site :focus-visible { outline:4px solid var(--sun); outline-offset:4px; box-shadow:0 0 0 8px var(--black) }
.site .ui-skip:focus { position:fixed; z-index:12; inset:12px auto auto 12px; background:var(--night); padding:12px }
.site img { display:block; width:100%; height:auto }
.site p { font:400 var(--copy)/1.5 var(--font-body); text-wrap:pretty; max-width:56ch }
.site .note { font-size:.9375rem; line-height:1.5; color:var(--muted) }
.site :is(h1,h2,h3) { font:400 clamp(3rem,5.25vw,4.75rem)/.9 var(--font-display); text-wrap:balance }
.site h3 { font-size:clamp(2rem,3.2vw,3rem) }
.voyage :is(h1,h2),.site .preview h1 { text-shadow:var(--shade) }
.site .promise { color:var(--sun) }
.site :is(.wrap,.wide) { margin-inline:auto; width:min(100% - var(--gutter)*2,1200px) }
.site .wrap { max-width:72rem; padding-block:var(--air) }
.site .brand { display:flex; align-items:center; gap:12px; color:var(--text); width:fit-content }
.site a:not(.key,.ui-btn,.brand) { color:var(--foam); text-decoration:underline; text-underline-offset:4px }
.site a:not(.key,.ui-btn,.brand):hover,.site summary:not(.key):hover { text-decoration:underline 2px; text-underline-offset:4px }
.site .stop { margin-top:var(--air) }
.site :is(section,.stop,#load,#status,#main) { scroll-margin-block-start:112px }
.site .pair { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:var(--space); align-items:center }
.site .stack { display:grid; grid-template-columns:minmax(0,1fr); align-content:center; gap:20px }
.site .centre { text-align:center; margin:auto }
.site :is(.actions,.tools,.choices) { display:flex; flex-wrap:wrap; align-items:center; gap:12px }
.site .panel,.site .frame { position:relative; isolation:isolate; padding:var(--pad) }
.site :is(.panel,.frame)::before {
  content:""; position:absolute; inset:0; z-index:-1; pointer-events:none; clip-path:var(--notches);
  background:var(--sea); box-shadow:inset 2px 2px var(--border),inset -2px -2px var(--black),inset 0 -8px #07071E80
}
.site .frame { padding:8px }
.site .key,.site .ui-btn.ui-game-frame {
  font:400 1.625rem/1 var(--font-display); color:var(--foam);
  display:inline-flex; align-items:center; justify-content:center; gap:8px;
  min-block-size:44px; padding:8px 16px; border:2px solid var(--black); transition:none;
  box-shadow:inset 2px 2px var(--rim),inset -2px -2px var(--base),0 4px var(--base),0 6px var(--black);
  background:var(--face); text-shadow:0 2px var(--ink);
  text-decoration:none; text-align:center; white-space:normal; overflow-wrap:anywhere
}
.site .key.action,.site .key[aria-pressed=true],.site .ui-btn.ui-game-frame {
  --face:var(--sun); --base:#B9774F; --rim:#FFF7E3; color:var(--ink); text-shadow:none
}
.site :is(.key,.ui-btn.ui-game-frame):hover { --rim:white; outline:2px solid var(--foam) }
.site :is(.key,.ui-btn.ui-game-frame):active {
  transform:translateY(4px); box-shadow:inset 0 4px var(--base),inset 0 0 0 2px var(--rim)
}
.site :is(.key,.ui-game-frame):focus-visible { outline:4px solid var(--sun); outline-offset:4px }
.site .actions :is(.key,.ui-game-frame) { font-size:1.875rem; min-block-size:52px; padding-inline:20px }
.site .ui-btn .ui-game-face { font:inherit; border:0; background:none; padding:0; color:inherit; text-shadow:inherit; box-shadow:none }
.site .ui-btn-text > span { overflow:visible; white-space:normal }
.site summary { list-style:none; display:flex; align-items:center; gap:8px }
.site summary::-webkit-details-marker { display:none }
.site details[open] > summary svg { transform:rotate(180deg) }
.site details[open] > summary span:first-child,.site details:not([open]) > summary span+span { display:none }
.site :is(.live,.tool) { display:none }
[data-tools=on] .site .tool { display:flex }
@media screen and (prefers-reduced-motion:no-preference) {
  [data-world=on] .site .static { display:none }
  [data-world=on] .site .live { display:flex }
  [data-world=on] [data-view=map] { touch-action:pan-y pinch-zoom; cursor:grab }
  [data-world=on] [data-view=map]:active { cursor:grabbing }
}

/* The frames, their still pictures and the inhabitants of the ledges. */
.site :is(.view,.figure) { display:block; overflow:hidden; position:relative; isolation:isolate }
.site .view { aspect-ratio:4/3; background:var(--black) }
.site .hero { aspect-ratio:400/190 }
.site .small { aspect-ratio:13/11 }
.site :is(.still,canvas) { position:absolute; inset:0; width:100%; height:100%; image-rendering:pixelated; object-fit:cover }
.site :not([data-live])>canvas,.site [data-live]>.still { visibility:hidden }
.site .figure { width:calc(var(--w,88) * var(--px)); height:calc(var(--h,80) * var(--px)); position:absolute; z-index:2 }
.site .figure .still { object-fit:contain; object-position:bottom }
.banner { position:relative; display:grid; place-items:center; text-align:center; padding:16px 18%; min-height:144px }
.banner h2 { max-width:21ch }
.banner .figure { bottom:-16px; left:calc(-1 * var(--gutter)); --w:100; --h:84 }

#arena .pair { margin-top:24px }

/* Header and the six-scene picture selector */
.site .topbar { position:sticky; top:0; z-index:10; background:var(--black); border-bottom:4px solid var(--sea) }
.topbar .wide,.topbar .links { display:flex; flex-wrap:wrap; gap:24px; align-items:center }
.topbar .wide { padding-block:8px 12px; min-height:72px }
.topbar .links { margin-inline:24px auto }
.topbar .links:last-child { display:none }
.topbar .links a { color:var(--foam); font-weight:600; font-size:1rem; overflow-wrap:normal }
.site .opening { padding-top:24px }
.site .intro { display:grid; grid-template-columns:1.6fr 1fr; align-items:center; gap:24px; margin-bottom:20px }
.site .intro h1 { font-size:clamp(3.5rem,5.8vw,4.875rem); letter-spacing:-.01em; line-height:.9; text-wrap:initial }
.intro .promise { display:block }
.welcome { display:grid; gap:16px }
.site .welcome p { line-height:1.4 }
.site .welcome .note { font-size:.875rem }
.site .welcome .note a { display:inline }
.site .topbar .links a { min-block-size:44px }
.site .topbar .links a:not(:hover,:focus-visible) { text-decoration:none }
.stage { position:relative }
.stage .hero { width:100%; max-height:clamp(280px,100svh - 344px,560px) }
.stage .frame { padding:12px }
.site .playback { position:absolute; display:flex; gap:8px; top:28px; right:28px }
.site .playback .key { padding:8px; width:44px; height:44px }
.site [aria-pressed=false] .waves,.site [aria-pressed=true] .mute { display:none }
.site .selector { display:flex; align-items:stretch; justify-content:center; gap:12px; margin:-60px auto 0; position:relative }
.site .belt { display:flex; align-items:center; padding:8px; background:var(--black); gap:4px }
.slot { position:relative; width:60px; aspect-ratio:1; display:grid; place-items:center; background:var(--night);
  box-shadow:inset 4px 4px var(--black),inset -2px -2px var(--border) }
.slot :is(button,input) { position:absolute; inset:0; width:100%; height:100%; margin:0; opacity:0; cursor:pointer }
.site .item { pointer-events:none; width:32px; height:32px; position:relative }
.slot:hover { background:var(--face) }
[data-world=on] .slot:has([aria-pressed=true]),html:not([data-world=on]) .slot:has(:checked) {
  outline:4px solid var(--sun); outline-offset:-4px; background:var(--sea); box-shadow:inset 0 0 0 6px var(--foam)
}
.slot:focus-within { outline:4px solid var(--sun)!important; outline-offset:0!important }
.slot:active .item { top:4px }
.tip { display:none; position:absolute; bottom:calc(100% + 16px); padding:8px 12px; background:var(--black);
  border:2px solid var(--border); width:max-content; pointer-events:none; z-index:3; color:var(--foam) }
.slot:is(:hover,:focus-within) .tip { display:block }
.site .captions { padding:8px 20px 12px; width:320px; align-content:center }
.site .captions p { font-size:.9375rem; line-height:1.4 }
.site .captions a { display:inline-flex; align-items:center; gap:8px; min-height:44px; margin-bottom:-4px }
.captions strong { display:block; font:400 1.875rem/.95 var(--font-display); color:var(--foam); margin-bottom:0 }
[data-picture]:not(:first-child),[data-caption]:not(:first-child) { display:none }
@supports selector(:has(input:checked)) {
  .site [data-picture],.site [data-caption] { display:none }
}

/* The terminal and its four services */
.site .terminal { padding:0; overflow:hidden; border:2px solid var(--border) }
.terminal .bar { background:var(--sea); display:flex; align-items:center; gap:8px; padding:12px 16px; font-weight:600 }
.terminal .bar::after { content:""; margin-left:auto; background:var(--muted); width:8px; height:8px; box-shadow:-16px 0 var(--muted),-32px 0 var(--muted) }
.site pre { white-space:pre-wrap; overflow-wrap:anywhere; padding:20px }
.site :is(pre,code,samp) { font:.9375rem/1.5 ui-monospace,monospace }
.site .terminal pre span,.site .terminal code { color:var(--foam) }
.site .terminal code { display:inline-block; position:relative; font-weight:700 }
.terminal code::after { content:""; position:absolute; width:.65ch; height:1em; top:.25em; background:var(--foam); margin-left:.3ch }
.site .terminal samp { color:var(--foam) }
.site .services,.site .stats,.site .legend { display:grid; gap:16px; grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)); margin-top:24px }
.services dt,.desk h3 { display:flex; gap:12px; align-items:center; font:400 2rem/1 var(--font-display); margin-bottom:12px }
.services svg,.desk h3 svg { color:var(--foam) }
.services dd { color:var(--muted) }

/* The match, the workbench and the map camera */
.site .choices { flex-wrap:wrap; align-items:stretch }
.site .template { flex:1 1 4.5rem; position:relative; isolation:isolate; display:grid; justify-items:center; gap:8px;
  padding:12px 4px; background:var(--sea); color:var(--foam); font:400 1.75rem/1 var(--font-display) }
html:not([data-world=on]) .site .template { background:var(--sea); color:var(--foam); padding:8px 0 }
html:not([data-world=on]) .site .choices { background:var(--sea); padding:8px }
.site .template .key { position:absolute; inset:0; width:100%; height:100%; z-index:-1 }
[data-world=on] .site .template:has([aria-pressed=true]) { color:var(--ink) }
.site .template span { pointer-events:none }
.site .template .item { width:48px; height:48px }
.site .rule { display:none; align-items:center; gap:12px; justify-content:space-between; flex-wrap:wrap; font-weight:600 }
[data-world=on] .game:has([data-say="arena:game=0"][aria-pressed=true]) .target,
[data-world=on] .game:has([data-say="arena:game=1"][aria-pressed=true]) .rounds,
[data-world=on] .game:has([data-say="arena:game=2"][aria-pressed=true]) .runs { display:flex }
.stepper { display:flex; gap:8px; align-items:center }
.site .stepper .key { width:44px; padding:4px; font-size:2rem }
.game input { width:4rem; padding:8px 4px; background:var(--black); border:2px solid var(--rim); text-align:center;
  font:400 1.75rem/.9 var(--font-display); appearance:textfield }
.game input::-webkit-inner-spin-button { appearance:none }
.site .publish { justify-content:space-between; align-items:center; gap:16px; flex-wrap:wrap }
.site [data-bot-status] { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%) }
.game b { font:400 1.5rem/1 var(--font-display) }
.publish ul { margin:0; padding:0; color:var(--muted) }
.publish li { display:flex; align-items:center; gap:8px; font-size:.875rem; line-height:1.75 }
.publish svg { border:2px solid var(--border); color:transparent }
.publish [data-value="1"] li:first-child svg,.publish [data-value="2"] li:not(:last-child) svg,
.publish [data-value="3"] svg { border:0; color:#8AD3B1 }
.site .score { flex-wrap:wrap; align-items:center; gap:4px 16px; line-height:1.4; font-variant-numeric:tabular-nums }
.score strong { color:var(--foam); font-weight:600 }
.score span:last-child { color:var(--muted) }
.site #workshop { margin-top:148px }
.site .workbench { padding:var(--space); position:relative }
.site .workbench h2 { font-size:clamp(2.75rem,4.5vw,4.25rem); text-wrap:initial }
.workbench .figure { clip-path:polygon(0 0,62% 0,62% 36%,70% 36%,70% 44%,100% 44%,100% 100%,0 100%); --w:100; left:4%; bottom:calc(100% - 36px); --px:2px }
.site .try { font-weight:600 }
.key-help { display:none }
.easel:has([data-paint]:focus-visible) .key-help { display:block }
.site .easel { position:relative }
.site [data-paint] { position:absolute; z-index:2; touch-action:none; cursor:crosshair; background:transparent; min-width:0; min-height:0 }
.site .held { position:relative; justify-content:center; text-align:center; width:fit-content; margin:8px auto 0;
  background:var(--sea); border:4px double var(--border); padding:8px 12px; color:var(--foam); font:400 1.5rem/1 var(--font-display) }
.site .held { align-items:center; flex-wrap:wrap; gap:4px 12px; max-width:100% }
.held span { font:400 .875rem/1.35 var(--font-body); color:var(--foam) }
.site .paintbox { color:var(--foam); flex-direction:column; gap:16px; padding:16px }
.paintbox .swatches { display:grid; grid-template-columns:repeat(7,minmax(0,1fr)); gap:4px }
.site .swatches label { display:grid; place-items:center; background:var(--paint); position:relative; height:44px; border:2px solid #FFF7E380;
  min-inline-size:0; box-shadow:inset 0 -4px #07071E80,inset 0 4px #FFF7E340 }
.swatches input { position:absolute; width:100%; height:100%; margin:0; inset:0; opacity:0; cursor:pointer }
.swatches label:is(:hover,:has(:checked)) { outline:4px solid var(--sun); outline-offset:0; z-index:1 }
.swatches label:has(:focus-visible) { outline:4px solid var(--sun); outline-offset:4px; z-index:2 }
.swatches label:has(:checked) span::after { content:""; display:block; margin:auto; width:8px; height:8px; background:var(--foam); box-shadow:0 0 0 2px var(--night) }
.site .swatches label:last-child { grid-column:span 2; background:var(--sea) }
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
.site .paintbox .key { flex:auto; font-size:1.5rem; padding:4px 8px; min-height:44px }
.site .paintbox summary { justify-content:center; min-height:44px }
.site .map-tools { align-items:center; justify-content:center; gap:16px }
.map-tools label { display:grid; flex:1; text-align:center; gap:4px; font-weight:600 }
.map-tools input { width:100%; margin:0; cursor:pointer; appearance:none; background:var(--black); border:2px solid var(--border); padding-inline:4px; min-height:44px }
.map-tools input::-webkit-slider-thumb { appearance:none; width:28px; height:28px; border:2px solid var(--foam); background:var(--sun); box-shadow:inset -4px -4px #B9774F }
.map-tools input::-moz-range-thumb { width:24px; height:24px; border:2px solid var(--foam); border-radius:0; background:var(--sun); box-shadow:inset -4px -4px #B9774F }

/* Studio */
.site .band { padding-block:40px 64px; background:var(--band) }
.site .band .banner .figure { bottom:-28px; left:0; --w:88 }
.site .desk { display:grid; gap:16px; grid-template-columns:repeat(3,minmax(0,1fr)); margin-top:12px }
.site .desk .servers { grid-column:span 2 }
.site .desk p,.site .desk blockquote { font:400 1rem/1.5 var(--font-body) }
.desk .entry { display:flex; align-items:center; gap:12px; padding-block:8px; min-height:48px; border-bottom:2px solid var(--border) }
.desk .entry:last-child { border-bottom:none }
.desk .entry>span:last-child { margin-left:auto; color:var(--muted) }
.desk :is(.servers,.backups) details { margin-top:12px }
.servers .entry { min-height:48px; display:grid; grid-template-columns:1fr 1fr 1fr }
.desk .ui-status-pill { display:flex; align-items:center; gap:4px; color:var(--foam); font-weight:600 }
.desk .ui-avatar { display:grid; place-items:center; width:32px; height:32px; font:400 1.5rem/1 var(--font-display); background:var(--face) }
.desk .ui-status-pill svg { color:#8AD3B1 }
.desk .report h3 svg { color:#FF8585 }
.desk .search { align-items:center; gap:8px; background:var(--black); padding-inline:12px; border:2px solid var(--border); height:44px }
.desk .search input { width:100%; background:transparent; border:none }
.desk .search:focus-within { outline:4px solid var(--sun) }
.desk .search input:focus-visible { outline:0; box-shadow:none }
.desk .players:has([data-player]:not([hidden])) .no-match { display:none }
.desk blockquote { border-left:4px solid var(--border); padding:8px 12px; margin:12px 0; background:var(--black) }
.site .desk .key { font-size:1.5rem; min-height:44px }
.desk details p,.desk .backups p { margin-top:16px }
.switch { display:flex; min-height:44px; gap:12px; align-items:center; padding-top:12px; cursor:pointer }
.site .switch input { appearance:none; width:52px; min-width:52px; min-height:28px; height:28px; margin:0; padding:4px; border:0; cursor:pointer; background:var(--black) }
.switch input::before { content:""; display:block; width:20px; height:20px; background:var(--foam); box-shadow:inset -4px -4px var(--border) }
.site .switch input:checked { background:var(--sun) }
.switch input:checked::before { background:var(--ink); transform:translateX(24px) }
.switch:has(:checked)~.stopped,.switch:not(:has(:checked))~.scheduled { display:none }
.site .studio-shot { margin-top:16px }
.studio-shot figcaption { margin-bottom:12px; font:400 2rem/1 var(--font-display) }
.studio-shot a { display:block; cursor:zoom-in }
.studio-shot img { border:4px solid var(--border) }
.studio-shot a:hover img { border-color:var(--foam) }
.switch:hover input { outline:2px solid var(--foam) }
.site .desk .switch input:focus-visible { outline:4px solid var(--sun) }

/* A plan needs a person to say yes. */
.site .chat { display:grid; gap:20px; margin-top:112px }
.site .chat .figure { --w:110; --h:84; bottom:calc(100% - 40px); left:-16px }
.site .chat p { font-size:1.0625rem; margin:0 }
.chat strong { display:block; color:var(--foam); font:400 1.875rem/1 var(--font-display); margin-bottom:4px }
.chat .ask { text-align:right; padding-left:48px; justify-self:end }
.chat .ask strong { color:var(--foam) }
.chat .plan { display:flex; align-items:center; gap:16px; padding:16px; background:var(--night); border-left:4px solid var(--border) }
.site .chat details p { padding-top:20px }

/* Measurements */
.site .stats,.site .legend { grid-template-columns:repeat(3,minmax(0,1fr)); margin:8px 0 }
.stats .panel { display:flex; flex-direction:column-reverse; text-align:center; gap:4px }
.stats dd { color:var(--foam); font:400 clamp(4rem,7vw,6.75rem)/.87 var(--font-display) }
.stats dt,.comparison dt { font-weight:600; font-size:var(--copy) }
.comparison dl { display:grid; gap:16px }
.comparison dl div { display:grid; grid-template-columns:1fr auto; align-items:center; gap:4px 12px }
.comparison dd { font:400 clamp(2rem,3vw,3rem)/1 var(--font-display) }
.comparison figcaption { font-size:var(--copy) }
.comparison a { gap:8px; font-weight:600; justify-self:start }
.site .meter { grid-column:1/-1; background:var(--sea); height:20px }
.site .meter span { display:block; height:100%; background:var(--sun); box-shadow:inset 0 -4px #07071E40 }
.site .meter.paper span { background:var(--paper) }
.site .legend h3 { font-size:2.5rem; color:var(--foam); margin-bottom:12px }
.site .legend li,.site .legend button { font:400 1rem/1.5 var(--font-body) }
.legend ul { margin:0; padding:0 0 0 20px; list-style:square }
.legend li::marker { color:var(--muted) }
.legend li:has(button:is(:hover,:focus))::marker { color:var(--sun) }
.site .legend button { color:var(--foam); align-items:center; text-align:left; white-space:normal; overflow-wrap:anywhere }
.site .legend button:is(:hover,:focus-visible) { text-decoration:underline; text-underline-offset:4px }
.site .legend li { padding-block:4px }
.site .later p { margin-top:12px }
.legend .frame { align-self:center }

/* Soil, command fields and the last harbour */
.site .ground { margin-top:144px; position:relative; isolation:isolate; padding:100px 40px 40px; color:var(--foam) }
.site .terrain { position:absolute; inset:0; height:64px; z-index:-1; clip-path:var(--notches) }
.ground .figure { --px:2px; --w:80; --h:76; right:4%; bottom:calc(100% - 32px) }
.ground .stack { max-width:860px; margin:auto }
.ground p { max-width:none }
.ground h2 { font-size:clamp(2.5rem,5vw,4rem); color:var(--foam); text-shadow:0 4px var(--black) }
.site .command { display:flex; flex-wrap:wrap; gap:12px; align-items:center; background:var(--sea); padding:12px 16px 16px; border:2px solid var(--border) }
.site .command pre { flex:1 1 32ch; padding:0; color:var(--foam) }
.site [data-copy-status]:empty { display:none }
.site [data-copy-status] { flex-basis:100% }
.site .command code { display:block; user-select:all }
.site #questions,.site .thanks { max-width:800px; margin:56px auto 0 }
.site #questions h3 { margin-bottom:16px }
.site #questions details { border-bottom:2px solid var(--border) }
.site #questions summary { justify-content:space-between; padding-block:16px; font-size:var(--copy) }
.site #questions p { margin-bottom:20px }
.site .thanks { margin-top:32px; color:var(--muted) }
.site #dawn { position:relative; padding-bottom:136px }
.site .farewell { display:flex; align-items:center; gap:var(--space); flex-wrap:wrap }
.site .farewell p { flex:1 1 24ch }
.site .farewell .ui-game-frame { font-size:1.875rem; padding:12px 24px }
#dawn .figure { --w:96; --h:64; right:4%; bottom:calc(-24 * var(--px)) }
.site .ui-footer { border-top:4px solid var(--border); background:var(--black) }
.site .ui-footer .wrap { padding-block:84px 40px }
.site .foot-links { display:flex; align-items:center; flex-wrap:wrap; gap:16px 24px; margin-bottom:16px }
.site .foot-links .brand { margin-right:auto }
.site .ui-footer-legal { color:var(--muted); font-size:1rem; max-width:none }
.site .notice h2 { margin-bottom:20px }
.site .notice p+p { margin-top:16px }
.site .mast,.site .preview { position:relative; isolation:isolate; overflow:hidden }
.site .mast img,.site .preview img { position:absolute; inset:0; height:100%; object-fit:cover; object-position:50% 56%; image-rendering:pixelated; z-index:-1 }
.site .mast .wide { display:flex; justify-content:space-between; gap:1rem; flex-wrap:wrap; padding-block:2rem; min-height:clamp(14rem,30svh,30rem); align-items:flex-start }
.site .mast .brand { padding:12px; background:var(--night) }
.site .mast .key { font-size:1.5rem }
.site .preview { width:1200px; height:630px; padding:36px 56px }
.site .preview h1 { margin-top:20px }
.site .preview { display:flex; align-items:center; background:var(--night) }
.site .preview img { inset:0 10px 0 auto; object-fit:contain; width:640px }
.site .preview .brand { margin-bottom:2.5rem }
.site .preview h1 { font-size:84px }
.site .preview h1 span { display:block }

/* With scripting disabled, browsers fetch even offscreen lazy images.
   Save the body-font request there. The offline handout embeds the font. */
@media (scripting:none) {
  @font-face { font-family:"Local Noto Sans"; src:local("Noto Sans") }
  html:has(link[rel=stylesheet]) { --font-body:"Local Noto Sans",system-ui,sans-serif }
}

/* A root-relative container also responds to text-only zoom. */
html { container:page / inline-size }
@container page (width < 60rem) {
  .site .topbar .links:not(:last-child) { display:none }
  .site .topbar .links:last-child { display:flex }
  .site .topbar .links { order:1; width:100%; justify-content:space-between; margin:4px 0 0 }
  .site .topbar .brand { margin-right:auto }
  .site .pair,.site .opening .intro { grid-template-columns:minmax(0,1fr) }
  .site .desk { grid-template-columns:repeat(auto-fit,minmax(min(18rem,100%),1fr)) }
  .site .desk .servers { grid-column:auto }
  @media (width >= 60rem) {
    .site .opening .intro h1 { font-size:clamp(3rem,8vw,4.5rem) }
    .site .opening .welcome { max-width:42rem }
    .site .topbar { position:relative }
  }
}
@container page (width < 30rem) {
  .site .topbar .links { gap:8px 12px }
  .site .topbar .links a { font:400 1.25rem/1 var(--font-display) }
  .site .topbar .wide { gap:8px }
}
@media (width < 72rem) {
  .site { --gutter:32px; --space:24px; --pad:20px; --copy:1rem; --air:80px }
  .topbar :is(.wide,.links) { gap:16px }
  .topbar .links { margin-left:8px }
  .site .intro { grid-template-columns:1.45fr 1fr }
  .site .intro h1 { font-size:5.8vw }
  .site .actions :is(.key,.ui-game-frame) { padding-inline:12px; font-size:1.625rem }
  .site .services dt { font-size:1.75rem }
  .site .banner { padding-inline:22% }
  .banner .figure { --px:2px }
  .site .band .banner .figure { left:-24px }
  .site .terminal :is(pre,code,samp) { font-size:.8125rem }
  .site .desk { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .site .desk .servers { grid-column:auto }
  .site .desk .backups { grid-column:1/-1; display:flex; flex-wrap:wrap; align-items:center; gap:16px 32px }
  .site .desk .backups :is(h3,p,.switch,details) { margin:0; padding:0 }
  .site .legend { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .site .legend .frame { grid-column:1/-1; justify-self:center; width:min(100%,400px) }
}
@media (width < 60rem) {
  .site { --gutter:24px; --pad:16px; --space:20px; --air:72px }
  .topbar .wide { flex-wrap:wrap; gap:4px 16px; padding:8px 0 }
  .topbar .links { order:1; width:100%; justify-content:space-between; margin:4px 0 0 }
  .topbar .brand { margin-right:auto }
  .site .intro { grid-template-columns:1fr; text-align:center; justify-items:center; gap:16px }
  .site .intro h1 { font-size:clamp(3.5rem,8vw,4.5rem) }
  .site .welcome { justify-items:center }
  .site .services { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .site .slot { width:48px }
  .site .captions { width:340px }
  .site .swatches { grid-template-columns:repeat(5,minmax(0,1fr)) }
  .site .swatches label:last-child { grid-column:span 3 }
  .site .choices { gap:4px }
  .site .template { font-size:1.5rem }
  .site .workbench .figure { left:0; --px:2px }
  .site .map-tools { gap:8px }
  .site .chat .figure { --px:2px }
  .site :is(section,.stop,#load,#status,#main) { scroll-margin-block-start:144px }
}
@media (width < 48rem) {
  .site { --gutter:16px; --px:2px; --air:64px; --space:20px; --pad:16px }
  .site .pair,.site .desk { grid-template-columns:minmax(0,1fr) }
  .site .pair { gap:24px }
  .site .topbar .links { gap:4px 12px; flex-wrap:wrap; justify-content:space-between }
  .topbar .links a { font:400 1.375rem/1 var(--font-display); min-block-size:44px; min-inline-size:0 }
  .site .topbar .brand { gap:8px }
  .site .topbar .ui-wordmark { width:80px }
  .site .topbar .ui-game-frame { font-size:1.5rem; padding:4px 12px; min-block-size:44px }
  .site .opening { padding-top:16px }
  .site .intro { text-align:left; justify-items:start; gap:16px; margin-bottom:20px }
  .site .intro h1 { font-size:clamp(2rem,10vw,4.5rem); line-height:.96 }
  .site .intro .promise { font-size:clamp(2.875rem,14vw,4.75rem); line-height:.92 }
  .site .welcome { justify-items:start }
  .site .actions :is(.key,.ui-game-frame) { font-size:1.5rem; min-block-size:44px }
  .site .actions { justify-content:flex-start; gap:8px }
  .site .playback { top:16px; right:16px; gap:4px }
  .site .playback .key { width:44px; height:44px; padding:4px }
  .stage .frame { padding:8px }
  .site .selector { margin-top:8px; flex-direction:column; gap:8px; align-items:center }
  .site .belt { gap:4px; padding:4px 2px; max-width:100%; justify-content:center }
  .site .slot { width:clamp(44px,11.5vw,56px) }
  .site .captions { width:min(100%,372px); text-align:center; padding:12px }
  .site .captions p { font-size:.875rem; margin-inline:auto }
  .slot:nth-child(-n+2) .tip { left:0 }
  .slot:nth-last-child(-n+2) .tip { right:0 }
  .site #arena { margin-top:112px }
  .site .banner { padding:0; min-height:0; margin-bottom:8px }
  .site .banner .figure,.site .band .banner .figure { --px:1px; bottom:calc(100% + 4px); left:-16px }
  .site .band .banner { margin-top:64px }
  .site .services { gap:8px; margin-top:16px }
  .site .services dt { font-size:1.625rem; gap:8px; flex-direction:column; align-items:start }
  .site .services dd { font-size:.875rem }
  .site .terminal pre { padding:12px }
  .site .stack { gap:16px }
  .site #workshop { margin-top:88px }
  .site .workbench { padding:16px }
  .site .workbench .figure { --px:1px; left:auto; right:0; bottom:calc(100% - 16px) }
  .site .workbench .stack { display:contents }
  .workbench .easel { grid-row:4 }
  .site .score { justify-content:space-between }
  .site .score b { flex-basis:100% }
  .site .map-tools .key { width:44px; padding:4px }
  .site .band { padding-block:32px }
  .site .chat { margin-top:0 }
  .site .chat .figure,.site #chart .live,.site #chart .frame { display:none }
  .site #chart .static { display:inline }
  .site .stats { gap:8px }
  .site .stats .panel { padding:16px 4px; justify-content:flex-end }
  .site .stats dd { font-size:clamp(2.5rem,12vw,4.25rem) }
  .site .stats dt { font-size:.875rem }
  .site .legend { grid-template-columns:minmax(0,1fr) }
  .site .legend li { padding-block:4px }

  .site .ground { padding:80px 12px 20px; margin-top:140px }
  .site .ground .stack { padding:0 }
  .site .command { padding:12px }
  .site .command code { font-size:.875rem }
  .site .farewell { gap:16px; flex-direction:column; align-items:flex-start }
  .site .farewell p { flex:auto }
  .site #dawn { padding-bottom:96px }
  .site .foot-links .brand { width:100% }
}
@media (width < 25rem) {
  .site .topbar .wide { gap:8px }
  .site .topbar .ui-wordmark { width:64px }
  .site .topbar .ui-game-frame { font-size:1.375rem; padding:4px 8px }
  .site .topbar .links a { font-size:1.25rem }
  .site .actions :is(.key,.ui-game-frame) { font-size:1.375rem; padding-inline:8px }
  .site .slot .item { width:24px; height:24px }
  .site .template { font-size:1.25rem }
  .site .paintbox { padding:12px }
  .site .swatches { grid-template-columns:repeat(4,minmax(0,1fr)) }
  .site .swatches label:last-child { grid-column:1/-1 }
}
@container page (width < 20rem) {
  .site .topbar { position:relative }
  .site .opening .intro h1,.site .opening .intro .promise,.site .voyage h2 { font-size:2rem }
  .site .desk .entry { display:flex; flex-wrap:wrap }
  .site .desk .entry>span:last-child { margin-left:0 }
  .site .services,.site .stats { grid-template-columns:minmax(0,1fr) }
}
@media (height < 32rem),(width < 20rem) {
  .site .topbar { position:relative }
}
@media screen and (prefers-reduced-motion:no-preference) {
  @supports (animation-timeline:view()) {
    [data-world=on] .site:not(:has([data-pause][aria-pressed=true])) .voyage h2 {
      animation:arrive auto steps(3) both; animation-timeline:view();
      animation-range:entry 0% entry 75%
    }
    .site:not(:has([data-pause][aria-pressed=true])) .terminal { view-timeline-name:--command }
    .site:not(:has([data-pause][aria-pressed=true])) .terminal code {
      animation:type-command auto steps(10) both; animation-timeline:--command;
      animation-range:entry 0% entry 55%
    }
    .site:not(:has([data-pause][aria-pressed=true])) .terminal samp {
      animation:ready auto steps(1) both; animation-timeline:--command;
      animation-range:entry 55% entry 65%
    }
  }
}
@keyframes arrive { from { transform:translateY(12px) } to { transform:translateY(0) } }
@keyframes type-command { from { clip-path:inset(0 100% 0 0) } to { clip-path:inset(0 -12px 0 0) } }
@keyframes ready { from { visibility:hidden } to { visibility:visible } }
@media print {
  .site,.site * { background:white!important; color:black!important; box-shadow:none!important; text-shadow:none!important }
  .site :is(.topbar,.live,.tool,.belt,.figure,.terrain,.ui-skip,.playback,canvas,.frame)::before,
  .site :is(.topbar,.live,.tool,.belt,.figure,.terrain,.ui-skip,.playback,canvas,.panel::before) { display:none!important }
  .site [data-live]>.still { visibility:visible }
  .site .static { display:inline }
  .site .stop { margin-top:24px }
  .site .panel::before { display:none }
  .site .frame { max-width:440px; width:100%; margin:auto }
  .site .selector { margin-top:0 }
  .site :is(h1,h2,h3) { font-size:24pt }
  .site p,.site .note { font-size:11pt }
  .site .meter span { background:currentColor!important; print-color-adjust:exact }
  .site details::details-content { content-visibility:visible; display:block }
  .site details:not([open]) > p { display:block }
  .site summary svg { display:none }
  .site :is(details,figure,pre,.frame,.panel) { break-inside:avoid }
}
"#;
