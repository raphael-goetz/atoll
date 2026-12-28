concat!(
r#"
.studio-groups-pager { padding-block:var(--space-2) }
.studio-groups-pager > span { margin-inline-end:auto }
.studio-groups { container:studio-groups / inline-size }
.studio-topology { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-4); align-items:start }
@container studio-groups (width >= 67rem) {
  .studio-topology { grid-template-columns:minmax(0,1fr) 20rem }
}
.studio-groups > .ui-data-scroll :is(th,td) { padding-block:var(--space-2) }
.studio-groups > .ui-data-scroll th > span { display:block }
.studio-groups > .ui-data-scroll th > details { display:none }
.studio-instance { display:grid; gap:var(--space-1); padding-block:var(--space-1) }
.studio-groups > .ui-row { column-gap:var(--space-5) }
@container studio-groups (width < 44rem) {
  .studio-group-phases { display:none }
  .studio-groups > .ui-data-scroll th > details { display:block }
  .studio-groups > .ui-data-scroll :is(th,td) { padding-inline:var(--space-1) }
}
"#,
r#"
.servers-scroll { position:relative; flex:none; max-width:100%; overflow:auto; min-width:0 }
.server-files .ui-data-toolbar { min-block-size:0 }
.server-files .ui-data-toolbar .ui-data-heading:not(:focus) { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%) }
.server-files .ui-data-scroll .ui-sort { padding-inline:0; justify-content:start }
.server-files .ui-data-scroll th[data-numeric=true] .ui-sort { justify-content:end }
.servers-table { width:100%; border-collapse:collapse; text-align:left; font-variant-numeric:tabular-nums }
.servers-table :is(td,th) { height:3.25rem; padding:.25rem .875rem; border-bottom:1px solid var(--card-edge); font:inherit; vertical-align:middle; overflow-wrap:anywhere }
.servers-table :is(td,th):first-child { padding-left:0 }
.servers-table :is(td,th):last-child { text-align:right; padding-right:.75rem }
.servers-table tr>:nth-child(3),.servers-copies tr>:nth-child(4) { text-align:right }
.servers-directory tr>:first-child { width:40% }
.servers-directory .servers-number { text-align:right }
.servers-square { position:relative; z-index:1; margin-inline-end:.5625rem }
.servers-kind { margin-inline-start:.25rem; font-size:.8125rem; color:var(--muted) }
.servers-table thead th { height:2.5rem; border-color:var(--border); color:var(--muted); font:400 .8125rem/1.45 var(--font-body) }
.servers-table thead button { min-height:2rem; background:transparent; color:inherit; border:0; font:inherit; cursor:pointer; padding:0 }
.servers-table thead button:hover,.servers-name:hover { text-decoration:underline; color:var(--accent) }
.servers-table tbody tr:is(:hover,:focus-within) { background:var(--canvas-band) }
.servers-table tbody tr { position:relative }
.servers-table tbody .servers-name::after { content:""; position:absolute; inset:0 }
.servers-table tbody .ui-btn { position:relative; z-index:1 }
.servers-table tbody tr:has(.servers-name:focus-visible) { outline:2px solid var(--focus); outline-offset:-2px }
.servers-table:is(.queue-places,.queue-games) tr>:last-child { text-align:left }
.servers-waiting { margin-block-start:.5rem }
.servers-waiting > .servers-work > div { min-width:0 }
.servers-name { font-weight:700; color:var(--text); text-decoration:none; padding-block:.25rem }
.servers-note { display:block; font-size:.8125rem; color:var(--muted); line-height:1.45; margin:0 }
.servers-columns { display:grid; grid-template-columns:minmax(0,1fr); gap:1.25rem; align-items:start }
@media (min-width:70rem) {
  .servers-columns:has(.servers-picture canvas:not([hidden])) { grid-template-columns:minmax(0,2fr) minmax(15rem,1fr); gap:2.5rem }
}
.servers-columns>* { min-width:0 }
.servers-aside { display:grid; gap:1.25rem; max-width:30rem }
.servers-aside:not(:has(canvas:not([hidden]))) { display:contents }
.servers-picture { margin:0 }
.servers-picture canvas { inline-size:100%; block-size:auto; aspect-ratio:12/7 }
.servers-picture:not(:has(canvas:not([hidden]))) { display:none }
.servers-picture figcaption { margin-top:.5rem }
.servers-game { margin:0 0 .25rem }
.servers-summary { display:flex; flex-wrap:wrap; align-items:center; gap:.45rem; color:var(--muted) }
.servers-work { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; gap:1.5rem }
.servers-work > .ui-side-panel { order:-1; width:100%; min-width:0 }
.servers-work:has(.ui-side-panel) .servers-columns { grid-template-columns:minmax(0,1fr); gap:1rem }
@media (min-width:72rem) {
  .servers-work:has(> .ui-side-panel) { grid-template-columns:minmax(0,1fr) min(42%,26rem) }
  .servers-work > .ui-side-panel { order:0; position:sticky; top:1rem; max-height:calc(100dvh - 5rem); overflow:auto }
}
.servers-main { min-width:0 }
.servers-list { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-6) }
.servers-main > .ui-page-details { margin-top:1.5rem }
.servers-policy { margin-top:.75rem }
.servers-joined { color:var(--muted); font-size:.8125rem }
@media (hover:hover) {
  .servers-players li:not(:hover,:focus-within) .servers-joined { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%) }
}
.servers-players ul,.servers-history { list-style:none; padding:0; margin:.75rem 0 }
.servers-players ul { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,18rem),1fr)); column-gap:1.5rem }
.servers-players li { padding-block:.375rem; overflow-wrap:anywhere }
.servers-players time,.servers-history time { color:var(--muted) }
.servers-events { margin-block-start:1.75rem }
.servers-events h3 { font:var(--type-caption); color:var(--muted); margin:1rem 0 0 }
.servers-history { margin-block:.25rem }
.servers-history li { padding-block:.5rem; border-bottom:1px solid var(--border); overflow-wrap:anywhere }
.servers-history li:has(> .servers-name) { position:relative }
.servers-history li > .servers-name { font-weight:inherit }
.servers-history li > .servers-name::after { content:""; position:absolute; inset:0 }
.servers-history li::after { content:""; display:block; clear:both }
.servers-history time { float:inline-end; margin-inline-start:.75rem; font-variant-numeric:tabular-nums }
.servers-history summary { cursor:pointer }
.servers-history summary:hover { color:var(--accent) }
.servers-history ol { padding-inline-start:1.5rem; color:var(--muted); font-size:.875rem }
.servers-history ol li { border:0 }
.servers-form { display:grid; grid-template-columns:minmax(0,1fr); gap:1rem; max-width:40rem }
.servers-form summary { cursor:pointer; padding-block:.5rem }
.servers-form > .ui-btn { justify-self:start }
.servers-fields { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)); gap:1rem }
.servers-kinds { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,9rem),1fr)); gap:1rem }
.servers-kinds button { align-self:stretch }
.servers-form p { margin:0 }
.servers-preview { font-size:1rem; max-width:60ch }
@media (max-width:50rem) {
  /* The page scrolls. No list inside it does. */
  .servers-scroll { overflow:visible }
  .servers-table,.servers-table tbody { display:block }
  .servers-table thead { position:absolute; width:1px; height:1px; clip-path:inset(50%); overflow:hidden }
  .servers-table thead:focus-within { position:relative; width:auto; height:auto; clip-path:none; display:block; overflow:auto }
  .servers-table tbody tr { display:grid; grid-template-columns:minmax(0,1fr) auto; gap:.5rem; padding:1rem 0; border-bottom:1px solid var(--border) }
  .servers-table tbody :is(td,th),.servers-table tbody tr>:last-child { padding:0; border:0; height:auto; width:auto; display:block; text-align:left; min-width:0 }
  .servers-table tbody td:nth-child(2) { grid-column:1 / -1; grid-row:2 }
  .servers-table tbody td:nth-child(3) { grid-column:2; grid-row:1; text-align:right }
  .servers-table tbody td:last-child { text-align:right }
  .servers-directory tbody .servers-number:nth-child(2) { grid-column:2; grid-row:1 }
  .servers-directory tbody .servers-number:nth-child(2) ~ .servers-number { grid-column:1/-1; grid-row:auto; text-align:left }
  .servers-table:is(.queue-places,.queue-games) tbody td:last-child { grid-column:1/-1; text-align:left }
  .servers-table td[data-label]:not(:empty)::before { content:attr(data-label); display:block; color:var(--muted); font-size:.8125rem }
  .servers-table tbody td:empty { display:none }
}
@media (pointer:coarse) { .servers-table thead button,.servers-name { min-height:2.75rem; display:inline-flex; align-items:center } }
"#,
include!("../machines/style.rs"), include!("console_style.rs"))
