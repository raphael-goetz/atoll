r#"
.players-desk { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; overflow-wrap:anywhere }
.players-main { min-inline-size:0; container:players / inline-size }
.players-main .ui-page-tabs { margin-block-end:var(--space-3) }
.players-main .ui-page-head { margin-block-end:var(--space-6) }
.players-main .ui-page-actions { max-inline-size:100% }
.players-search { display:flex; align-items:start; inline-size:18rem; max-inline-size:100% }
.players-search .ui-field { flex:1 1 15rem; min-inline-size:0 }
.players-server-select { inline-size:12rem; max-inline-size:100% }
.players-server-select label,.players-search label,.players-desk .ui-side-panel > .ui-panel-title h2 {
  position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%); white-space:nowrap }
.players-table { border-collapse:collapse; text-align:start; inline-size:100%; table-layout:fixed }
.players-table :is(th,td) { text-align:start; padding:.5rem .75rem .5rem 0; border-block-end:1px solid var(--card-edge) }
.players-table thead th { padding-block:0; border-color:var(--border); font:400 .8125rem/1.5 var(--font-body); color:var(--muted) }
.players-table thead th { block-size:2.5rem }
.players-table th:first-child { inline-size:38% }
.players-pages { justify-content:flex-end; padding-block:var(--space-3) }
.players-table tbody tr { position:relative; height:3.25rem }
.players-table tbody tr:hover,.players-inbox-list :is(button,a):hover { background:var(--raised) }
.players-desk .players-name { display:inline; margin:0; border:0; padding:0; background:none; cursor:pointer;
  font:inherit; font-weight:700; color:var(--text); text-align:start; text-decoration:none; overflow-wrap:anywhere }
.players-table .players-name::after { content:""; position:absolute; inset:0 }
.players-table .players-name:focus-visible::after { outline:2px solid var(--focus); outline-offset:-2px }
.players-desk .players-name:hover { text-decoration:underline }
.players-desk :is(.ui-stack,.players-advice,.players-profile,.players-action) > .ui-btn { justify-self:start; align-self:flex-start; inline-size:auto }
.players-desk .studio-support-notes > .ui-btn { justify-self:start; align-self:flex-start; inline-size:auto }
.players-active { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) var(--space-3);
  padding:var(--space-3); background:var(--raised); border-inline-start:3px solid var(--warning) }
.players-active > p { flex:1 1 12rem; min-inline-size:0 }
#players-stopped { margin-block-end:var(--space-4) }
.players-stopped th:first-child { inline-size:22% }
.players-stopped tr :is(.ui-btn,p) { position:relative; z-index:1; margin:0 }
.players-muted,.players-advice,.players-snippet { color:var(--muted) }
.players-selected,.players-inbox-list li > [aria-pressed=true] { background:var(--selected) }
.players-desk .ui-side-panel { position:relative; overflow:auto; overflow-wrap:anywhere; max-block-size:none; max-inline-size:100% }
.players-desk .ui-side-panel > .ui-panel-title { position:absolute; inset-inline-end:var(--space-3); inset-block-start:var(--space-3) }
.players-profile,.players-history { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-4) }
.players-profile { gap:var(--space-6) }
.players-profile > header { gap:var(--space-4); padding-inline-end:var(--space-7,1.75rem); flex-wrap:nowrap }
.players-profile h2 { font:400 2.25rem/1 var(--font-display) }
.players-profile h3,.players-report h3 { font:400 1.75rem/1.1 var(--font-display) }
.players-profile :is(p,h2,h3),.players-report p,.players-chat p { margin:0 }
.players-head { flex:none; image-rendering:pixelated }
.players-actions,.players-action { gap:var(--space-2) }
.players-actions .ui-btn { padding-inline:.8rem }
.players-profile .ui-page-details + .ui-page-details { margin-block-start:calc(-1 * var(--space-4)) }
.players-day { display:grid; grid-template-columns:auto minmax(0,1fr); gap:var(--space-2) }
.players-day p + p { margin-block-start:.5rem }
.players-link { justify-self:start; color:var(--text); padding:.5rem 1rem; text-decoration:none; font-weight:600;
  font-size:.875rem; border:1px solid var(--edge); background:var(--raised) }
.players-link:hover { border-color:var(--text) }
.players-observation { position:sticky; inset-block-end:0; background:var(--canvas-band); padding:var(--space-3); border-block-start:1px solid var(--border) }
.players-chat-log,.players-events,.players-inbox-list,.studio-support-notes ul { margin:0; padding:0; list-style:none }
.players-chat { display:flex; flex-wrap:wrap; align-items:flex-end; gap:var(--space-4); margin-block:var(--space-4) }
.players-chat > :not(.players-filters,.players-chat-tools) { flex-basis:100%; min-inline-size:0 }
/* One row: the filters and the two controls of the stream. */
.players-chat > .players-filters { display:contents }
.players-chat details[open] { flex-basis:100% }
.players-filters { align-items:end; max-inline-size:100% }
.players-filters > .ui-field { min-inline-size:min(13rem,100%) }
.players-filters summary { padding-block:.5rem; color:var(--muted) }
.players-chat-tools { margin-inline-start:auto; justify-content:flex-end }
.players-chat > .ui-page-wait { min-block-size:10rem }
.players-queue > .ui-page-wait { min-block-size:15rem }
.players-chat-log { position:relative; max-inline-size:55rem; max-block-size:calc(100dvh - 20rem); min-block-size:10rem; overflow:auto }
.players-chat-log li { display:flex; align-items:baseline; gap:var(--space-3); padding-block:.25rem; line-height:1.55 }
.players-chat-log li > div { flex:1 1 0; min-inline-size:0 }
.players-chat-log time { flex:none; font-variant-numeric:tabular-nums }
.players-chat-log .players-name { flex:none; max-inline-size:12rem; padding-block:0 }
.players-chat-place { margin-inline-start:auto; text-align:end }
.players-chat-log li:has(.players-chat-day) { flex-wrap:wrap }
.players-chat-day { flex:0 0 100%; padding-block:var(--space-3) var(--space-1); border-block-end:1px solid var(--card-edge) }
.players-chat-log p,.players-events p,.players-evidence p { white-space:pre-wrap; overflow-wrap:anywhere }
.players-mask { color:var(--warning); font:600 .8125rem/1.5 var(--font-body) }
.players-inbox { margin-block:var(--space-5); display:grid; grid-template-columns:minmax(14rem,30%) minmax(0,1fr);
  align-items:start; gap:var(--space-8) }
.players-inbox > * { min-inline-size:0 }
.players-inbox-back { display:none }
.players-inbox-list { position:relative; overflow:auto; max-block-size:max(15rem,calc(100dvh - 24rem)); scroll-padding:var(--space-1) }
.players-inbox-list li { border-block-end:1px solid var(--card-edge) }
.players-inbox-list :is(a,button) { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-1);
  inline-size:100%; background-color:transparent; color:inherit; text-align:start; font:inherit; text-decoration:none;
  padding:var(--space-3); cursor:pointer; border:0; outline-offset:-3px }
.players-inbox-list .players-selected,.players-inbox-list .players-pick[data-selected=true] { background:var(--selected) }
.players-pick { position:relative }
.players-inbox-kind { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-1); min-inline-size:0 }
.players-inbox-kind svg { flex:none }
.players-pick > button:not(.players-name)::after { content:""; position:absolute; inset:0 }
.players-pick > button:not(.players-name):focus-visible::after { outline:2px solid var(--focus); outline-offset:-2px }
.players-desk .players-pick > .players-name { position:relative; z-index:1; width:auto; padding:.75rem .75rem .25rem; line-height:1.4 }
.players-desk .players-pick > :is(button,a):not(.players-name) { padding-block-start:0; background:transparent }
.players-inbox-list .players-pick:not([data-selected=true]):hover { background:var(--raised) }
.players-snippet { overflow:hidden; white-space:nowrap; text-overflow:ellipsis }
.players-profile .players-snippet { white-space:normal; display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:3 }
.studio-support-thread :is(.ui-thread,.ui-message) { border:0; background:transparent }
.studio-support-thread .ui-thread-log { max-block-size:clamp(10rem,calc(100dvh - 38rem),33rem); padding-inline:0 }
.studio-support-thread .ui-composer { position:sticky; inset-block-end:0; z-index:1; padding:var(--space-3) 0;
  background:var(--canvas); border:0; border-block-start:1px solid var(--border) }
.studio-support-notes,.players-note,.players-evidence { margin:0; padding-inline-start:var(--space-4); border-inline-start:3px solid var(--warning) }
.studio-support-notes li p { margin:0; overflow-wrap:anywhere }
.players-evidence { border-color:var(--border) }
.players-events li { margin-block-end:var(--space-3) }
.players-advice { display:grid; gap:var(--space-2); line-height:1.5 }
.players-figures { margin:0; max-inline-size:42rem }
.players-figures > div { display:flex; justify-content:space-between; flex-wrap:wrap; gap:.25rem 1rem;
  padding-block:.5rem; border-block-end:1px solid var(--card-edge) }
.players-figures dt { color:var(--muted) }
.players-figures dd { margin:0; font-variant-numeric:tabular-nums }
/* On a phone the messages come first. The search in the header finds people
   from here too. */
@media (width < 768px) {
  .players-main:not([data-tab=Players]) > .ui-page-head > .ui-page-actions { display:none }
}
@media (width >= 70rem) {
  .players-desk:has(.ui-side-panel) { grid-template-columns:minmax(0,1fr) 26.25rem; column-gap:var(--ui-gutter);
    margin-inline-end:calc(-1 * var(--ui-gutter)) }
  .players-desk .ui-side-panel { position:sticky; inset-block-start:calc(-1 * var(--space-8));
    block-size:calc(100dvh - 3.5rem); margin-block:calc(-1 * var(--space-8)) calc(-1 * var(--ui-gutter)) }
}
@media (width < 70rem) {
  .players-desk .ui-side-panel { grid-row:1; inline-size:100%; border:0; border-block-end:1px solid var(--border); margin-block-end:var(--space-6) }
}
@container players (width < 47rem) {
  .players-inbox { grid-template-columns:minmax(0,1fr); gap:var(--space-5) }
  .players-inbox-list { max-block-size:none; overflow:visible }
  .players-inbox[data-detail=list] .players-inbox-detail,
  .players-inbox[data-detail=open] .players-queue { display:none }
  .players-inbox-back { display:block; margin-block-end:var(--space-3) }
  .studio-support-thread .ui-thread-log { max-block-size:clamp(12rem,40dvh,28rem) }
  .studio-support-thread .ui-composer { position:static }
  .players-main .ui-page-tabs { column-gap:var(--space-3) }
  /* The list stands alone here, so nothing is open. */
  .players-inbox[data-detail=list] .players-pick[data-selected=true]:not(:hover) { background:transparent; outline:none }
  /* What waits comes first on a small screen. */
  .players-main .ui-page-head { margin-block-end:var(--space-3) }
  .players-inbox { margin-block:var(--space-2) }
  .players-queue > .ui-field:first-child { flex-direction:row; align-items:center; gap:var(--space-2) }
}
@container players (width < 30rem) {
  .players-table :is(th,td) { padding-inline-end:.375rem; font-size:.875rem }
  .players-chat-log li { flex-wrap:wrap; gap:0 var(--space-2) }
  .players-chat-log li > div { order:1; flex-basis:100% }
  .players-day { grid-template-columns:minmax(0,1fr) }
  .players-stopped thead { position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%) }
  .players-stopped,.players-stopped tbody { display:block }
  .players-stopped tbody tr { display:grid; block-size:auto; padding-block:var(--space-2); border-block-end:1px solid var(--card-edge) }
  .players-stopped tbody :is(th,td) { inline-size:auto; padding-block:.125rem; border:0 }
}
@media (forced-colors:active) {
  .players-selected,.players-pick[data-selected=true],.players-inbox-list [aria-pressed=true] { outline:2px solid Highlight; outline-offset:-2px }
}
"#
