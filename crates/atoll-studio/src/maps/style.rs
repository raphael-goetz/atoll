r#"
.map-library,.map-page { min-inline-size:0; gap:var(--space-5); overflow-wrap:anywhere; container:map-page / inline-size }
.map-filters { align-items:end }
.map-filters > .ui-field { flex:1 1 16rem; max-inline-size:32rem }
.map-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,20rem),1fr)); gap:var(--space-5) }
.map-thumb { display:grid; place-items:center; inline-size:100%; block-size:100%; overflow:hidden; background:var(--canvas-band) }
.map-picture { inline-size:100%; block-size:100%; min-block-size:0; object-fit:contain; image-rendering:pixelated; background:var(--art-basalt) }
.map-thumb .ui-caption { padding:var(--space-3) }
.map-facts { display:grid; gap:var(--space-1); min-inline-size:0 }
.map-facts > button,.map-library > button { justify-self:start; align-self:start }
.map-render,.map-versions { gap:var(--space-3) }
.map-versions { padding-block:var(--space-4); border-block:1px solid var(--border) }
.map-render > .ui-row > span:first-child { margin-inline-end:auto }
.map-render .ui-progress,.map-workspace .ui-progress { flex:1 1 14rem; max-inline-size:min(100%,24rem) }
.map-page > .ui-page-head { margin-block-end:0 }
.ui .map-page { gap:var(--space-3) }
/* Reading focus rests on this page while the map loads. It needs no caret. */
.map-page > .ui-page-head { caret-color:transparent }
.map-scene { position:relative; container:map-scene / inline-size }
.map-pick { --map-height:min(60dvh,32rem) }
.map-scene .map-tools { position:absolute; inset-block-start:.75rem; inset-inline-start:.75rem; z-index:2;
  flex-wrap:nowrap; inline-size:max-content; max-inline-size:calc(100% - 1.5rem);
  padding:.25rem; gap:.25rem; background:var(--canvas); border:1px solid var(--card-edge) }
.map-scene .map-readout { position:absolute; inset-block-start:4rem; inset-inline-start:.75rem; z-index:2;
  padding:.25rem .75rem; max-inline-size:calc(100% - 1.5rem); background:var(--canvas); border:1px solid var(--card-edge) }
.map-tools .ui-btn[aria-pressed=true] { background:var(--card); color:var(--text); box-shadow:inset 0 -2px var(--series-1) }
.map-tools .ui-btn { position:relative; flex:none }
/* Always one row. First the signs give way, then the words. The word stays the
   name and the tooltip of the button. */
@container map-scene (width < 42rem) { .map-tools .ui-btn { --control-padding:var(--space-2) } }
@container map-scene (26rem <= width < 42rem) { .map-tools .ui-btn:not([data-square]) .ui-icon { display:none } }
@container map-scene (width < 26rem) { .map-tools .ui-btn-text { position:absolute; inset:0; opacity:0 } }
/* Leave room for the light switch without reducing touch targets. */
@container map-scene (width < 42rem) {
  .map-tools:has(#map-lighting) .ui-btn { min-inline-size:var(--ui-target) }
}
@container map-scene (width < 30rem) {
  .map-tools:has(#map-lighting) { position:absolute; overflow-x:auto }
  .map-tools:has(#map-lighting) .ui-btn-text { position:absolute; inset:0; opacity:0 }
  .map-tools:has(#map-lighting) .ui-icon { display:block }
}
.map-workspace { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; --map-height:max(22rem,calc(100dvh - 11.5rem)) }
.map-workspace[data-panel=true] { grid-template-columns:minmax(0,1fr) clamp(20rem,31%,25rem) }
.map-scene,.map-inspector { min-inline-size:0 }
.map-page [hidden] { display:none !important }
.map-stage { position:relative; block-size:var(--map-height); background:var(--canvas-band) }
.map-stage canvas { display:block; inline-size:100%; block-size:100%; touch-action:none; cursor:crosshair }
.map-stage:not(:focus-within) .map-reticle { display:none }
.map-overlay { position:absolute; inset:0; inline-size:100%; block-size:100%; pointer-events:none; overflow:hidden }
.map-reticle { position:absolute; top:50%; left:50%; transform:translate(-50%,-50%); pointer-events:none;
  font:var(--type-subhead); letter-spacing:var(--tracking-subhead); color:var(--text); text-shadow:0 0 2px var(--canvas),0 0 4px var(--canvas) }
.map-coordinates,.map-orientation { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,5rem),1fr)); gap:var(--space-2) }
.map-orientation { grid-template-columns:repeat(auto-fit,minmax(min(100%,8rem),1fr)) }
.map-camera-settings .ui-row { align-items:end }
.map-camera-settings ul,.map-entries { padding:0; list-style:none; margin:0 }
.map-entries > li { border-block-start:1px solid var(--card-edge) }
.map-entries summary { padding-block:var(--space-2); cursor:pointer }
.map-entries .map-entries { padding-inline-start:var(--space-4) }
.map-entry { display:flex; justify-content:space-between; align-items:baseline; gap:var(--space-3); inline-size:100%;
  padding:var(--space-2) 0; border:0; background:none; color:inherit; font:inherit; text-align:start; cursor:pointer }
.map-entry:hover > :first-child { text-decoration:underline }
.map-entry > :first-child { min-inline-size:0; overflow-wrap:anywhere }
.map-entry > .ui-caption { flex:none; font-variant-numeric:tabular-nums }
.map-entry-more { gap:var(--space-2); padding-block-end:var(--space-3) }
.map-entries > li[data-picked=true] { border-inline-start:3px solid var(--series-1); padding-inline-start:var(--space-3) }
.map-inspector { position:relative; padding:var(--space-4); border-inline-start:1px solid var(--border); background:var(--canvas-band);
  max-block-size:var(--map-height); overflow:auto; scrollbar-gutter:stable }
.map-inspector-head { justify-content:space-between; margin-block-end:var(--space-4) }
.map-placeholder { display:grid; place-items:center; min-block-size:var(--map-height); padding:var(--space-4); background:var(--canvas-band) }
.map-flat,.map-placeholder { padding-block-start:5rem }
.map-flat .map-thumb { block-size:min(60dvh,36rem) }
.map-help,.map-progress { margin-block-start:var(--space-2) }
@container map-page (width < 46rem) {
  .map-workspace[data-panel=true] { grid-template-columns:minmax(0,1fr); gap:var(--space-3) }
  .map-inspector { max-block-size:none; overflow:visible; border:0; padding:var(--space-3) }
  .map-workspace { --map-height:max(22rem,calc(100dvh - 13rem)) }
  .map-workspace[data-panel=true] { --map-height:50dvh }
}
"#
