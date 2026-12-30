pub(crate) const CSS: &str = r#"
.ui-page-head,.ui-page-actions,.ui-page-row,.ui-page-tabs {
  display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-3) }
.ui-page-head { justify-content:space-between; align-items:end; margin-block-end:var(--space-6) }
.ui-page-head h1 { font:var(--type-title); letter-spacing:var(--tracking-title) }
.ui-page-head .ui-page-link { color:var(--muted); font-size:.875rem; white-space:pre; margin-block-end:var(--space-1) }
.ui-page-summary { color:var(--muted); margin-block-start:var(--space-2); min-block-size:1lh }
.ui-page-actions { gap:var(--space-2) }
.ui-page-head > .ui-page-actions:has(.ui-btn[data-square]) { margin-inline-start:auto }
.ui-page-link { color:inherit; text-decoration:none; max-inline-size:100% }
.ui-page-link:hover { text-decoration:underline }
.ui-page-tabs { gap:0 var(--space-6); border-block-end:1px solid var(--border); margin-block-end:var(--space-6) }
.ui-page-tabs .ui-page-link { color:var(--muted); gap:var(--space-2); padding-block:var(--space-2); border-block-end:3px solid transparent }
.ui-page-tabs .ui-page-link { transition:none }
.ui-page-tabs .ui-page-link:is([aria-current],:active) { color:var(--text); border-color:var(--series-1) }
.ui-page-tabs:has(:active) [aria-current]:not(:active) { color:var(--muted); border-color:transparent }
.ui-wait-count { display:inline-block; padding-inline:.375rem; font:600 .8125rem/1.4 var(--font-body);
  font-variant-numeric:tabular-nums; background:var(--tag-yellow); color:var(--on-tag-yellow) }
.ui-step-list { list-style:none; margin:0; padding:0; max-inline-size:48rem }
.ui-connected-step { position:relative; display:grid; grid-template-columns:2rem minmax(0,1fr);
  gap:var(--space-3); padding-block-end:var(--space-6) }
.ui-connected-step:not(:last-child)::before { content:""; position:absolute; inset-inline-start:1rem;
  inset-block:2rem 0; border-inline-start:1px solid var(--edge) }
.ui-step-number { display:grid; place-items:center; block-size:2rem; background:var(--raised);
  font:var(--type-label); letter-spacing:var(--tracking-label); font-variant-numeric:tabular-nums }
.ui-connected-step:has(details[open]) .ui-step-number { color:var(--accent); background:var(--selected) }
.ui-connected-step > details { border-block-end:1px solid var(--border); padding-block-end:var(--space-3) }
.ui-connected-step > details > summary { padding-block:var(--space-1); min-block-size:var(--size-sm) }
.ui-connected-step > details > summary .ui-caption { color:var(--accent) }
.ui-connected-step > details > .ui-stack { margin-block-start:var(--space-3); max-inline-size:32rem }
.ui-state-text { display:inline-flex; align-items:baseline; gap:.5625rem; --square:var(--edge) }
.ui-state-text::before { content:""; flex:none; inline-size:.5625rem; block-size:.5625rem; background:var(--square) }
.ui-state-text[data-mood=good] { --square:var(--success) }
.ui-state-text[data-mood=attention] { --square:var(--warning) }
.ui-state-text[data-mood=bad] { --square:var(--danger) }
.ui-page-row { min-block-size:3.75rem; padding-block:.375rem; border-block-end:1px solid var(--card-edge); column-gap:var(--space-4) }
.ui-row-text { flex:1 1 12rem }
.ui-page-detail,.ui-copy-field[data-compact=true] { color:var(--muted); font:400 .8125rem/1.46 var(--font-body) }
.ui-thing { --pad:1.125rem; display:flex; flex-direction:column; align-items:start; gap:.625rem; position:relative;
  isolation:isolate; padding:var(--pad); background:var(--card); border:1px solid var(--card-edge); color:var(--text); overflow-wrap:anywhere }
.ui-thing:is(:hover,:focus-within) { border-color:var(--card-edge-hover) }
.ui-thing h2,.ui-thing h3,.ui-thing strong { font:400 1.75rem/1 var(--font-display); letter-spacing:normal }
.ui-thing .ui-page-link::after { content:""; position:absolute; inset:0 }
.ui-thing .ui-page-actions { position:relative; margin-block-start:auto; padding-block-start:var(--space-1) }
.ui-thing-picture { display:grid; overflow:hidden; place-items:center; inline-size:calc(100% + 2 * var(--pad)); aspect-ratio:2;
  margin:calc(-1 * var(--pad)) calc(-1 * var(--pad)) var(--space-1) }
.ui-thing-picture > :is(img,svg,canvas) { inline-size:100%; block-size:100%; object-fit:cover; image-rendering:pixelated }
.ui-figure { display:grid; align-content:start; width:fit-content; max-inline-size:100%; gap:var(--space-1); color:var(--muted) }
.ui-figure strong { font:400 3.5rem/.9 var(--font-display); font-variant-numeric:tabular-nums; color:var(--text) }
.ui-figure .ui-spark { inline-size:9.375rem; max-inline-size:100%; margin-block-start:.375rem }
.ui-copy-field { display:grid; grid-template-columns:minmax(0,1fr); gap:.375rem }
.ui-copy-field > div { display:flex; align-items:center; border:1px solid var(--border); padding-inline:var(--space-3) 0; gap:var(--space-1) }
.ui-copy-field code { flex:auto; user-select:all; color:var(--text) }
.ui-copy-field > :empty { display:none }
.ui-copy-field[data-compact=true] { padding:.625rem .25rem .625rem .75rem; border:1px solid var(--border); gap:0 }
.ui-copy-field[data-compact=true] > div { padding:0; border:0 }
.ui-copy-field[data-compact=true] code { font-size:.8125rem }
.ui-page-details { border-block-start:1px solid var(--border); padding-block:var(--space-2) }
/* A list row already ends with a line. */
.ui-page-row + .ui-page-details { border-block-start:0 }
.ui-page-details > summary { color:var(--muted); font-weight:400; padding-block:.375rem }
.ui-page-details > summary:hover { color:var(--text) }
.ui .ui-steps { inline-size:min(53.75rem,100% - var(--space-8)); padding:clamp(1rem,3vw,2rem); margin-block-start:min(8dvh,4.5rem) }
.ui-steps .ui-panel-actions > :first-child:not(:last-child) { margin-inline-end:auto }
.ui-steps-problem { flex:none; margin:0; overflow-wrap:anywhere }
.ui-steps .ui-panel-title span { color:var(--muted) }
.ui .ui-choice { --pad:.875rem; gap:var(--space-1); white-space:normal; text-transform:none; text-align:start; letter-spacing:normal }
.ui-choice strong { display:inline-flex; align-items:center; gap:var(--space-2); font-size:1.5rem }
.ui-choice .ui-thing-picture { aspect-ratio:5/3 }
.ui-choice[aria-pressed=true] { border-color:var(--accent); box-shadow:inset 0 0 0 1px var(--accent) }
.ui .ui-side-panel { position:relative; inset:auto; margin:0; inline-size:min(100%,26.25rem); max-inline-size:100%; color:var(--text);
  background:var(--canvas-band); border:0; border-inline-start:1px solid var(--border); padding:clamp(1rem,2vw,1.75rem) }
.ui-page-wait { display:grid; gap:var(--space-4); padding-block:var(--space-3) }
.ui-page-wait > :last-child { inline-size:60% }
@media (width < 768px) {
  /* The menu ends the line of the title. Other actions follow below. */
  .ui-page-head:has(> .ui-page-actions > .ui-menu-root > .ui-menu-target > .ui-menu-trigger[data-square]) {
    align-items:start;
    > div:first-child { flex:1 1 calc(100% - 3.5rem - var(--space-3)); min-inline-size:0 }
    > .ui-page-actions { display:contents }
    > .ui-page-actions > * { order:2 }
    > .ui-page-actions > .ui-menu-root { order:1; margin-inline-start:auto }
  }
  .ui-page-tabs { column-gap:var(--space-4) }
  .ui .ui-side-panel { inline-size:100%; border:0; border-block-start:1px solid var(--border) }
}
@media (forced-colors:active) {
  .ui-thing[aria-pressed=true],.ui-page-tabs [aria-current] { border-color:Highlight }
}
"#;
