r#"
.games { container:games / inline-size; overflow-wrap:anywhere }
.games-gallery,.games-choices,.games-fields,.games-sections,.games-section,.games-overview,
.games-wizard,.games-story-body,.games-entry,.games-error { display:grid; grid-template-columns:minmax(0,1fr) }
.games-gallery { grid-template-columns:repeat(auto-fill,minmax(min(100%,19rem),1fr)); gap:1.25rem; margin-block-end:var(--space-6) }
.games-card-state { min-block-size:1lh }
.games-picture { display:block; position:relative; inline-size:100%; aspect-ratio:18/11; overflow:hidden }
.ui-thing-picture .games-picture { block-size:100%; aspect-ratio:auto }
.games-picture > :is(canvas,svg) { position:absolute; inset:0; inline-size:100%; block-size:100%; image-rendering:pixelated }
@media (prefers-reduced-motion:no-preference) {
  .games-picture[data-fade] > :is(canvas,svg) { animation:ui-show-loading var(--motion-base) var(--ease-standard) }
}
.games-picture:has(.games-note) { display:grid; aspect-ratio:auto; border:0 }
.games-map-link { display:grid; gap:var(--space-2); justify-items:start }
.games-map-link:hover .games-picture { border-color:var(--accent) }
#game-map,#game-rounds { scroll-margin-block:5rem }
.games-story { margin-block:var(--space-6) }
.games code { user-select:all }
.games-version-note { color:var(--muted) }
.games-wizard { gap:var(--space-6); overflow-wrap:anywhere }
.games-wizard > p:first-child { color:var(--muted) }
.games-choices { gap:.875rem; grid-template-columns:repeat(auto-fit,minmax(min(100%,10rem),1fr)) }
.games-map-choices { max-inline-size:32rem }
.games-split,.games-save,.games-bests li { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-3) }
.games-split { justify-content:space-between }
.games-section h2,.games-error h2 { font:400 1.75rem/1 var(--font-display); letter-spacing:normal }
.games-overview { grid-template-columns:minmax(0,2fr) minmax(0,1fr); gap:2.5rem; align-items:start }
.games-sections { gap:var(--space-8); align-content:start }
.games-section,.games-story-body,.games-error { gap:var(--space-3); align-content:start }
.games :is(.games-section,.games-sections,.games-gallery,.games-error) > .ui-btn { justify-self:start }
.games-entry { gap:var(--space-2) }
.games-entry .games-picture { margin-block-end:var(--space-3); border:1px solid var(--card-edge) }
.games-stations { display:grid; grid-template-columns:repeat(4,minmax(0,1fr)); list-style:none; margin:0 0 var(--space-6); padding:0 }
.games-stations li { border-block-start:3px solid var(--border); padding:var(--space-4) var(--space-3) 0 0 }
.games-stations li[data-done=true] { border-color:var(--success) }
.games-stations li[data-now=true] { border-color:var(--accent) }
.games-changes { margin:0; padding-inline-start:1.25rem }
.games-stations strong { font-weight:500 }
.games-stations p,.games-note { font-size:.8125rem; color:var(--muted); line-height:1.46 }
.games-stations .ui-btn { margin-block-start:var(--space-3) }
.games-stations .ui-page-details { border:0; padding:0 }
.games-results,.games-timeline { position:relative; flex:none; overflow:auto; font-variant-numeric:tabular-nums }
.games-results table { inline-size:100%; border-collapse:collapse; text-align:start }
.games-results th { font-size:.8125rem; color:var(--muted); font-weight:400; text-align:start; height:2.5rem; border-block-end:1px solid var(--border) }
.games-results td { height:3.25rem; border-block-end:1px solid var(--card-edge) }
.games-results :is(th,td) { padding:.375rem .875rem .375rem 0 }
.games-results .games-number { text-align:end; white-space:nowrap; padding-inline-end:0; padding-inline-start:.75rem }
.games-bests { padding:0; margin:0; list-style:none }
.games-bests li,.games-version { padding-block:var(--space-3); border-block-end:1px solid var(--card-edge) }
.games-bests li > :last-child { margin-inline-start:auto; font-variant-numeric:tabular-nums }
.games-timeline { max-block-size:20rem; padding-inline-start:2rem; font-size:.8125rem }
.games-fields { grid-template-columns:repeat(auto-fill,minmax(min(100%,15rem),1fr)); align-items:start; gap:var(--space-4) var(--space-6) }
.games-rule { display:grid; gap:var(--space-1); min-inline-size:0 }
.games-rule[data-custom=false]:not(:focus-within) .ui-field-help { display:none }
.games-changed { color:var(--accent); font-size:.8125rem }
.games-save { position:sticky; inset-block-end:0; background:var(--canvas-band); padding:var(--space-4); border-block-start:1px solid var(--border) }
.games-save > p { margin-inline-end:auto }
.games-rule,.games-fields .ui-field { scroll-margin-block:6rem }
.games-error,.games-feedback { padding-inline-start:var(--space-4); border-inline-start:3px solid var(--danger); margin-block-end:var(--space-4) }
.games-feedback { border-color:var(--accent) }
@container games (width < 55rem) {
  .games-overview { grid-template-columns:minmax(0,1fr); gap:var(--space-6) }
  .games-entry { max-inline-size:30rem }
  .games-stations { grid-template-columns:repeat(2,minmax(0,1fr)); row-gap:var(--space-4) }
}
@container games (width < 30rem) {
  .games-stations { grid-template-columns:minmax(0,1fr); gap:0 }
  .games-stations li { padding:var(--space-2) 0 var(--space-2) var(--space-3); border:0; border-inline-start:3px solid var(--border) }
  .games-results table { font-size:.875rem }
  .games-results :is(th,td):not(.games-number) { min-inline-size:6rem; padding-inline-end:.375rem }
}
@media (height < 32rem) { .games-save { position:static } }
"#
