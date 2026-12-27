r#"
.map-library,.map-page { min-inline-size:0; gap:var(--space-5); overflow-wrap:anywhere; container:map-page / inline-size }
.map-filters { align-items:end }
.map-filters > .ui-field { flex:1 1 16rem; max-inline-size:32rem }
.map-filters details > summary { cursor:pointer; padding-block:var(--space-2) }
.map-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,20rem),1fr)); gap:var(--space-5) }
.map-thumb { display:grid; place-items:center; inline-size:100%; block-size:100%; overflow:hidden; background:var(--canvas-band) }
.map-thumb canvas { object-fit:contain; inline-size:100%; block-size:100%; min-block-size:0 }
.map-facts,.map-branches { display:grid; gap:var(--space-1); min-inline-size:0 }
.map-branches { justify-items:start }
.map-branches a { max-inline-size:100% }
.map-title { gap:var(--space-3) }
.map-title details { margin-inline-start:auto }
.map-title code { user-select:all }
.map-render { gap:var(--space-2) }
.map-render > .ui-row > span:first-child { margin-inline-end:auto }
.map-render .ui-progress,.map-workspace .ui-progress { flex:1 1 14rem; max-inline-size:min(100%,24rem) }
.map-page { container:map-page / inline-size }
.map-workspace { display:grid; grid-template-columns:minmax(0,1fr) clamp(20rem,31%,25rem); gap:var(--space-4); align-items:start }
.map-scene,.map-inspector { padding:var(--space-4); gap:var(--space-3) }
.map-stage { position:relative; block-size:clamp(20rem,54dvh,53rem); background:var(--canvas) }
.map-stage canvas { display:block; inline-size:100%; block-size:100%; touch-action:none; cursor:crosshair }
.map-overlay { position:absolute; inset:0; inline-size:100%; block-size:100%; pointer-events:none; overflow:hidden }
.map-reticle { position:absolute; top:50%; left:50%; transform:translate(-50%,-50%); pointer-events:none;
  font:var(--type-subhead); letter-spacing:var(--tracking-subhead); color:var(--text); text-shadow:0 0 2px var(--canvas),0 0 4px var(--canvas) }
.map-coordinates,.map-orientation { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,5rem),1fr)); gap:var(--space-2) }
.map-orientation { grid-template-columns:repeat(auto-fit,minmax(min(100%,8rem),1fr)) }
.map-camera-settings .ui-row { align-items:end }
.map-camera-settings ul,.map-entries { padding:0; list-style:none; margin:0 }
.map-entries > li { gap:var(--space-2) }
.map-inspector { max-block-size:80dvh; overflow:auto; position:relative; scrollbar-gutter:stable }
:fullscreen > .map-inspector { max-block-size:none; overflow:visible }
.map-placeholder { display:grid; place-items:center; min-block-size:20rem; padding:var(--space-4) }
@container map-page (width < 46rem) {
  .map-workspace { grid-template-columns:minmax(0,1fr) }
  .map-inspector { max-block-size:none; overflow:visible }
  .map-stage { block-size:48dvh }
  .map-title details { margin-inline-start:0 }
  .map-scene,.map-inspector { padding:var(--space-3) }
}
"#
