//! Poster layout on the Studio foundations. The drawings have transparent
//! shores, so no heading or control has to compete with the pixels.

pub(crate) const CSS: &str = r#"
.site {
  --gutter: clamp(1.25rem, 5vw, 5rem);
  --air: clamp(4rem, 8vw, 8rem);
  --copy: clamp(1rem, 1.34vw, 1.25rem);
  --promise: var(--art-mint);
  --ocean: #081E38;
}
@media (prefers-color-scheme:light) {
  [data-theme="system"] .site { --promise:var(--success) }
}
.site .wide,.site .wrap {
  width:min(calc(100% - var(--gutter) * 2), 90rem);
  margin-inline:auto;
}
.site .wrap { max-width:72rem; padding-block:var(--air) }
.site .split { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:clamp(2rem,7vw,7.5rem); align-items:center }
.site .band { background:var(--canvas-band) }
.site img { display:block; width:100%; height:auto }
.site p { font:var(--type-body); letter-spacing:var(--tracking-body); font-size:var(--copy); line-height:1.65; text-wrap:pretty; max-width:56ch }
.site p+p { margin-block-start:1rem }
.site h1,.site h2,.site h3 { line-height:.94; text-wrap:balance }
.site h2 { font-size:clamp(3rem,5.6vw,5.75rem); margin-block-end:1.5rem }
.site h3 { font-size:clamp(2.375rem,4vw,4rem); margin-block-end:1rem }
.site .ui-skip:focus { position:absolute; inset:8px auto auto 8px; z-index:1; padding:8px 16px; background:var(--canvas) }
.site .mast,.site nav,.site .brand,.site .actions,.site .stage { display:flex; align-items:center; flex-wrap:wrap }
.site .mast { min-height:6rem; padding-block:1rem; gap:1rem 2.5rem }
.site .brand { gap:12px; color:var(--text); flex:none }
.site nav { margin-inline-start:auto; gap:clamp(1rem,3vw,2.5rem) }
.site nav a,.site .stage { color:var(--text); font-weight:500; text-underline-offset:6px; text-decoration-color:var(--border) }
.site nav a:hover,.site .stage:hover { text-decoration-color:currentColor }
.site .stage { gap:8px; font:var(--type-label); letter-spacing:var(--tracking-label); color:var(--warning) }
.stage::before { content:""; width:8px; height:8px; background:currentColor }
.site .hero { display:grid; align-items:center; grid-template-columns:43% 57%; padding-block:clamp(2rem,4.5vw,5rem) var(--air) }
.site h1 { font:var(--type-display); letter-spacing:var(--tracking-display); font-size:clamp(3rem,6.12vw,6.125rem); line-height:.9; text-wrap:initial }
.site h1 span { display:block }
.site .promise { color:var(--promise) }
.site .opening p,.site .preview p { margin-block:1.75rem 2rem; max-width:38ch; font:var(--type-lead); letter-spacing:var(--tracking-lead); font-size:clamp(1.125rem,1.58vw,1.5rem) }
.site .actions { gap:.75rem 1.75rem }
.site .actions .ui-btn { font:var(--type-subhead); letter-spacing:var(--tracking-subhead); text-transform:none }
.site .actions .ui-game-face { padding-inline:1.5rem }
.site .actions a:not(.ui-btn) { gap:8px; min-height:44px; font-weight:550; text-underline-offset:5px }
.site .sea { position:relative; isolation:isolate; width:100% }
.sea figcaption span {
  position:absolute; transform:translateX(-50%); white-space:nowrap; padding:1px 6px 3px;
  font:var(--type-label); letter-spacing:var(--tracking-label); font-size:clamp(16px,1.5vw,24px);
  background:var(--ocean); color:var(--art-foam)
}
.site .studio,.site .machine > :is(h2,p) { text-align:center }
.site .studio p,.site .machine > p { margin-inline:auto }
.site .studio figure { margin-top:clamp(2rem,4vw,4rem) }
.site .studio figcaption { margin-top:1rem }
/* Two 16:10 images stacked with a gap match the height of the large one. */
.shots { --gap:clamp(.75rem,1.3vw,1.5rem); display:grid; gap:var(--gap); grid-template-columns:1fr calc((100% - 2.6 * var(--gap)) / 3) }
.shots a { display:block; cursor:zoom-in }
.shots a:first-child { grid-row:span 2 }
.site .shots img,.site .press .screens img { border:1px solid var(--border) }
.site .shots a:hover img,.site .press .screens a:hover img { border-color:var(--accent) }
.shots.full { grid-template-columns:minmax(0,1fr) }
.site .results { margin-block:clamp(3rem,6vw,6rem) }
.site .chart figcaption { font:var(--type-metric); letter-spacing:var(--tracking-metric); font-size:clamp(2.375rem,4vw,4rem); line-height:.94; text-wrap:balance; margin-bottom:1rem }
.site .chart dl { margin-block:2rem }
.chart dl div { display:grid; grid-template-columns:1fr auto; align-items:baseline; gap:8px 1rem; margin-block:1.5rem }
.chart dt { font-size:var(--copy) }
.chart dd:not(.meter) { font:var(--type-metric); letter-spacing:var(--tracking-metric); font-variant-numeric:tabular-nums }
.meter { grid-column:1/-1 }
.meter span { display:block; height:1.25rem; background:var(--edge) }
.chart dl div:first-child .meter span { background:var(--series-2) }
.site .note { color:var(--muted); font-size:1rem; line-height:1.55 }
.site .make { max-width:66rem }
.site .make h2 { text-align:center; margin-bottom:clamp(2.5rem,5vw,5rem) }
.make ol { margin:0; padding:0; list-style:none; display:grid; gap:clamp(3rem,5vw,5rem) }
.make li { display:grid; align-items:center; grid-template-columns:40% 1fr; gap:clamp(1rem,5vw,5rem) }
.make li:nth-child(even) { grid-template-columns:1fr 40% }
.make li:nth-child(even) img { grid-area:1/2 }
.make li img { width:min(100%,21rem); justify-self:center }
.make li:last-child img { width:min(100%,18rem) }
.site .night { background:var(--art-depth); color:var(--art-foam); position:relative }
.site .night::after,.site .night::before {
  content:""; position:absolute; inset:0 0 auto; height:12px; background:var(--art-basalt);
  clip-path:polygon(0 0,100% 0,100% 100%,87% 100%,87% 50%,72% 50%,72% 75%,57% 75%,57% 25%,35% 25%,35% 50%,12% 50%,12% 100%,0 100%)
}
.site .night::after { inset:auto 0 0; transform:rotate(180deg) }
.site .night .wrap { max-width:80rem; gap:clamp(1rem,4vw,5rem) }
.site .night h2 { font-size:clamp(3.75rem,7.4vw,7.25rem); color:var(--art-sun) }
.site .night p { max-width:40ch }
.site .night .origin { margin-top:1.75rem; color:var(--art-cloud) }
.site .command { padding-top:clamp(3rem,6vw,6rem); border-top:1px solid var(--border) }
.site .command figure { color:var(--text); background:var(--canvas-band); border:1px solid var(--border) }
.site .command figcaption { display:flex; align-items:center; gap:12px; padding:1rem 1.5rem; border-bottom:1px solid var(--border); color:var(--muted) }
.site .command pre { padding:clamp(1rem,3vw,2.5rem); white-space:pre-wrap; overflow-wrap:anywhere }
.site .command :is(pre,code,samp) { font:clamp(.875rem,1.32vw,1.125rem)/1.65 ui-monospace,monospace }
.site .command pre span { color:var(--success) }
.site .command code { font-weight:700 }
.site .load { text-align:center }
.site .load p { margin-inline:auto }
.site .load dl { display:flex; flex-wrap:wrap; justify-content:center; gap:1.5rem clamp(1.5rem,4vw,4rem); margin-block:2rem }
.site .load dl div { display:flex; flex-direction:column-reverse; gap:8px }
.load dt { font-size:var(--copy) }
.load dd { color:var(--promise); font:var(--type-display); letter-spacing:var(--tracking-display); font-size:clamp(4rem,8vw,8rem) }
.status .split { align-items:start; margin-top:3rem }
.site .status h3 { font-size:clamp(2.25rem,3.8vw,3.5rem) }
.status ul { padding-inline-start:1.25rem; list-style-type:square; font-size:var(--copy); line-height:1.6; margin-bottom:0 }
.status li { padding-inline-start:6px; margin-block-start:.75rem }
.status li::marker { color:var(--success) }
.status .split div+div li::marker { color:var(--warning) }
.site .questions { display:grid; grid-template-columns:1fr 2fr; gap:1.5rem; margin-top:var(--air); padding-top:3rem; border-top:1px solid var(--border) }
.questions details { border-bottom:1px solid var(--border) }
.questions summary { display:flex; align-items:center; justify-content:space-between; gap:1rem; padding-block:1.375rem; font-size:var(--copy); list-style:none }
.questions summary::-webkit-details-marker { display:none }
.questions summary:hover { color:var(--accent) }
.questions details[open] svg { transform:rotate(180deg) }
.site .questions p { margin-block:0 1.5rem; max-width:60ch }
.site .ui-footer { background:var(--canvas) }
.site .ui-footer .wrap { padding-block:3rem }
.site .foot-links { display:flex; flex-wrap:wrap; align-items:center; gap:.75rem 1.75rem; margin-bottom:1.5rem }
.site .foot-links .brand { margin-right:auto }
.site .ui-footer-legal { max-width:none; font-size:1rem; color:var(--muted) }
.site .preview { display:grid; width:1200px; height:630px; align-items:center; grid-template-columns:44% 56%; padding:0 44px 0 60px }
.site .preview h1 { font-size:76px; margin-top:3rem }
.site .preview p { margin-bottom:0; font-size:22px }
.preview .sea figcaption span { font-size:18px }
@media (width < 64rem) {
  .site .hero { grid-template-columns:1fr; gap:2.5rem; justify-items:center; text-align:center; padding-top:2.5rem }
  .site .hero h1 { font-size:clamp(3rem,9vw,5.75rem) }
  .site .opening p { margin-inline:auto }
  .site .actions { justify-content:center }
  .site .hero .sea { max-width:44rem }
  .site .mast { column-gap:1.5rem }
}
@media (width < 48rem) {
  .site .mast { justify-content:space-between; min-height:4.5rem }
  .site .mast nav { display:none }
  .site .hero h1 { font-size:clamp(2.5rem,13.55vw,5.25rem) }
  .site .hero { padding-block:2.5rem 3.5rem; gap:2rem }
  .site .hero .sea { width:calc(100% + var(--gutter)); max-width:100vw }
  .site .hero .sea figcaption span { padding:0 4px 2px; line-height:1 }
  .site .opening p { margin-block:1.25rem 1.5rem }
  .site .actions { column-gap:1rem }
  .site .actions .ui-game-face { padding-inline:1rem }
  .site .actions .ui-btn { font-size:1.625rem }
  .site .wrap { max-width:34rem }
  .shots { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .shots a:first-child { grid-area:1/1/2/-1 }
  .site .split,.site .questions,.make li,.make li:nth-child(even) { grid-template-columns:minmax(0,1fr) }
  .make li:nth-child(even) img { grid-area:auto }
  .make li img,.make li:last-child img { width:min(78%,16rem) }
  .site .make h2 { text-align:start; margin-bottom:2rem }
  .site .night .wrap { max-width:34rem; gap:2rem }
  .site .night h2 { font-size:clamp(3.25rem,14vw,5rem) }
  .site .load dl { column-gap:1.5rem }
  .load dd { font-size:clamp(4rem,17vw,6rem) }
  .site .command figcaption { padding:1rem }
}
@media (forced-colors:active) {
  .site .chart dl div .meter span { background:CanvasText; forced-color-adjust:none }
  .site .sea figcaption span { background:Canvas; color:CanvasText }
  .site .actions .ui-btn { border-color:LinkText }
}
@media print {
  .site { --canvas:white; --canvas-band:white; --text:black; --muted:black; --promise:black; --air:1.5rem; --copy:11pt; --gutter:0rem; --border:#757575 }
  .site .mast nav,.site .stage,.site .actions,.site .ui-skip,.site .night::after,.site .night::before { display:none }
  .site .hero { padding-block:1rem; gap:1rem }
  .site .hero h1,.site h2,.site .night h2 { font-size:34pt; color:black }
  .site h3,.site .status h3,.site .chart figcaption { font-size:24pt }
  .site .hero .sea { max-width:26rem }
  .site .sea figcaption span { print-color-adjust:exact; font-size:10pt }
  .site .wrap,.site .night .wrap { max-width:none }
  .site .make ol { gap:1rem }
  .site .make li,.site .make li:nth-child(even) { grid-template-columns:25% 1fr; gap:1rem }
  .site .make li:nth-child(even) img { grid-area:auto }
  .site .make li img,.site .night img { max-width:14rem }
  .site .studio figure,.site .questions { margin-top:1rem }
  .site .studio figure { break-inside:avoid }
  .site .results { margin-block:1.5rem }
  .site .results,.site .command { grid-template-columns:repeat(2,minmax(0,1fr)); gap:1rem }
  .site .load dd { font-size:40pt }
  .site .command,.site .questions { padding-top:1rem }
  .site .night,.site .night .origin,.site .ui-footer { color:black; background:white }
  .site .meter span { print-color-adjust:exact }
  .site details::details-content { content-visibility:visible; display:block }
  .site details:not([open]) > p { display:block }
  .site summary { padding-block:.5rem }
  .site summary svg { display:none }
  .site :is(.hero,.split,.chart,li,details,.load,footer) { break-inside:avoid }
  .site :is(h2,h3) { break-after:avoid }
}
"#;
