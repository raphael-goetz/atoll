//! Studio-specific layout appended to the shared token projection by xtask.

pub(super) const STUDIO_CSS: &str = r#"
.studio-entry { min-block-size:100dvh; display:grid; align-content:center; justify-items:center; padding:var(--space-4);
  background:radial-gradient(ellipse at 50% 0%, var(--selected), transparent 62%), var(--canvas) }
.studio-form { inline-size:min(100%, 28rem); padding:var(--space-8); gap:var(--space-6);
  border:1px solid var(--border); background:var(--surface); border-radius:var(--radius-dialog) }
.studio-form header { padding-block-end:var(--space-4); border-block-end:1px solid var(--border) }
.studio-form header strong { font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.studio-form header button, .studio-freshness > div, .studio-missing span { margin-inline-start:auto }
.studio-form form > p:not([role]),.studio-setup p,.studio-waiting,.studio-missing svg { color:var(--muted) }
.studio-form form h1 { margin-block-end:calc(-1 * var(--space-2)) }
.studio-form summary, .studio-overview summary, .studio-console summary { padding-block:var(--space-2); color:var(--accent) }
.studio-setup { display:grid; gap:var(--space-2); padding:var(--space-4); background:var(--canvas); border-radius:var(--radius-panel) }
.studio-setup code { color:var(--text); user-select:all }
.studio-json { white-space:pre-wrap; overflow-wrap:anywhere; background:var(--canvas); padding:var(--space-3);
  border-radius:var(--radius-control); font:var(--type-code); letter-spacing:var(--tracking-code) }
.studio-console { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,24rem),1fr));
  gap:var(--space-4); align-items:start }
.studio-console form > div, .studio-console summary, .studio-console pre { max-inline-size:100% }
.studio-console .studio-json { max-block-size:32rem; overflow:auto }
.studio-metrics > * { grid-column:span 4 }
.studio-overview > :first-child { grid-column:span 7 }
.studio-overview > :last-child { grid-column:span 5 }
.studio-waiting { display:grid; justify-items:center; text-align:center; gap:var(--space-3); padding-block:var(--space-8) }
.studio-topics { margin:0; padding-inline-start:var(--space-5) }
.studio-missing { padding-block-end:var(--space-3); border-block-end:1px solid var(--border) }
.studio-overview .ui-data-scroll th { font-weight:normal }
.studio-overview .ui-data-scroll tr > :last-child { text-align:end; color:var(--muted) }
@media (width < 1200px) {
  .studio-metrics > :last-child,.studio-overview > :is(:first-child,:last-child) { grid-column:1 / -1 }
}
@media (width < 768px) {
  .studio-freshness > div { margin-inline-start:0 }
}
@media (width < 480px) {
  .studio-form { padding:var(--space-4); gap:var(--space-4) }
  .ui .studio-form header { gap:var(--space-1) }
}
.studio-groups-pager { padding-block:var(--space-2) }
.studio-groups-pager > span { margin-inline-end:auto }
.studio-groups .ui-data-scroll :is(th,td) { padding-block:var(--space-2) }
.studio-groups .ui-data-scroll tr > :nth-child(2) { text-align:end }
.studio-groups th > span { display:block }
.studio-groups th details { display:none }
.studio-groups th summary { color:var(--accent); margin-block-start:var(--space-1) }
@media (width < 768px) {
  .studio-group-phases { display:none }
  .studio-groups th details { display:block }
  .studio-groups .ui-data-scroll :is(th,td) { padding-inline:var(--space-1) }
}
.map-library > .ui-row { align-items:end }
.map-library > .ui-row .ui-field { flex:1 1 16rem; max-inline-size:32rem }
.map-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,17rem),1fr)); gap:var(--space-4) }
.map-card,.map-inspector,.map-scene {
  border:1px solid var(--border); border-radius:var(--radius-panel); background:var(--surface) }
.map-card { overflow:hidden }
.map-card > .ui-stack,.map-scene,.map-inspector { padding:var(--space-4) }
.map-card > .ui-stack,.map-scene,.map-inspector .ui-stack { gap:var(--space-3) }
.map-thumb { display:grid; place-items:center; aspect-ratio:16/9; color:var(--muted);
  border-block-end:1px solid var(--border); background:var(--canvas) }
.map-thumb canvas { object-fit:contain; inline-size:100%; block-size:100%; min-block-size:0; image-rendering:pixelated }
.map-card a,.map-title a,.map-page summary { min-block-size:var(--size-sm); color:var(--accent) }
.map-title { gap:var(--space-3) }
.map-title details { margin-inline-start:auto }
.map-title code { user-select:all }
.map-render { gap:var(--space-2) }
.map-render > .ui-row > span:first-child { margin-inline-end:auto }
.map-workspace { display:grid; grid-template-columns:minmax(0,1fr) 20rem; gap:var(--space-4); align-items:start }
.map-stage { position:relative; block-size:clamp(20rem,54dvh,53rem); background:var(--canvas); border-radius:var(--radius-control) }
.map-stage canvas { display:block; inline-size:100%; block-size:100%; touch-action:none;
  cursor:crosshair; border-radius:inherit }
.map-stage canvas:focus-visible { outline:3px solid var(--focus); outline-offset:3px }
.map-overlay { position:absolute; inset:0; inline-size:100%; block-size:100%; pointer-events:none; overflow:hidden }
.map-reticle { position:absolute; top:50%; left:50%; transform:translate(-50%,-50%); pointer-events:none;
  font:var(--type-subhead); color:var(--text); text-shadow:0 0 2px var(--canvas),0 0 4px var(--canvas) }
.map-coordinates { display:grid; grid-template-columns:repeat(3,minmax(0,1fr)); gap:var(--space-2) }
.map-camera-settings .ui-row { align-items:end }
.map-camera-settings ul,.map-inspector ul { padding:0; list-style:none; margin:0 }
.map-inspector li,.map-progress,.map-inspector > section { border-block-start:1px solid var(--border); padding-block-start:var(--space-3) }
.map-inspector textarea { inline-size:100%; background:var(--canvas); border:1px solid var(--border);
  border-radius:var(--radius-control); padding:var(--space-2); font:var(--type-code) }
.map-inspector { max-block-size:80dvh; overflow:auto; scrollbar-gutter:stable }
.map-placeholder { display:grid; place-items:center; min-block-size:20rem; color:var(--muted); text-align:center }
.map-page { container-type:inline-size }
@container (width < 46rem) {
  .map-workspace { grid-template-columns:1fr }
  .map-inspector { max-block-size:none; overflow:visible }
  .map-stage { block-size:48dvh }
  .map-title details { margin-inline-start:0 }
  .map-scene,.map-inspector { padding:var(--space-3) }
}
"#;
