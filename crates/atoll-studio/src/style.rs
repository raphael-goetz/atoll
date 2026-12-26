//! Studio-specific layout appended to the shared token projection by xtask.

pub(super) const STUDIO_CSS: &str = r#"
.studio-entry { min-block-size:100dvh; display:grid; grid-template-columns:minmax(0,1fr);
  place-content:center; justify-items:center; padding:var(--space-6) var(--space-4) }
.studio-form { inline-size:min(100%,30rem); gap:var(--space-6) }
.studio-setup { display:grid; gap:var(--space-2) }
.studio-setup code,.studio-instance code { user-select:all }
.ui-bar-extra .studio-sheet-feedback { display:none }
.studio-freshness > div { margin-inline-start:auto }
.studio-console { container:studio-console / inline-size }
.studio-console-layout { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; gap:var(--space-4) }
.studio-console-body { padding:var(--space-4) }
.studio-console .ui-code-scroll { max-block-size:32rem }
.studio-fullscreen-result { display:none }
:fullscreen .studio-fullscreen-result { display:block }
.studio-catalog > .ui-pane:not(:fullscreen) { display:none }
.studio-operation-list { max-block-size:50dvh; overflow:auto; position:relative; padding:var(--space-1); margin:calc(-1 * var(--space-1)) }
.studio-catalog :fullscreen .studio-operation-list { max-block-size:none }
@container studio-console (width >= 68rem) {
  .studio-console-layout:has(.studio-catalog) { grid-template-columns:18rem minmax(0,1fr) }
  .studio-catalog > .ui-pane:not(:fullscreen) { display:block }
  .studio-catalog > .ui-field { display:none }
}
.studio-player-search > .ui-field { flex:1 1 18rem; max-inline-size:36rem }
.studio-metrics { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr)); gap:var(--ui-gap) }
.studio-insights .insights-filters { align-items:end }
.insights-filters .ui-segments { align-self:end }
.insights-filters .ui-field { flex:1 1 14rem; max-inline-size:24rem }
.insights-panels { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,25rem),1fr)); gap:var(--ui-gap) }
.insights-values { margin:0 }
.insights-values > div { display:flex; flex-wrap:wrap; align-items:baseline; gap:var(--space-2);
  padding-block:var(--space-2); border-block-end:var(--stroke-hairline) solid var(--border) }
.insights-values dd { margin:0; margin-inline-start:auto; font:var(--type-subhead);
  letter-spacing:var(--tracking-subhead); font-variant-numeric:tabular-nums }
.studio-support-inbox { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,24rem),1fr)); gap:var(--ui-gap); align-items:start }
.studio-support-list { margin:0; padding:0; list-style:none }
.studio-support-notes { padding:var(--space-4); border:var(--stroke-strong,2px) dashed var(--warning); background:var(--canvas-band,var(--surface)) }
.studio-support-notes ul { margin:0; padding:0; list-style:none }
.studio-support-notes li p { margin:0; overflow-wrap:anywhere }
.studio-waiting { display:grid; justify-items:center; text-align:center; gap:var(--space-3); padding-block:var(--space-8) }
.studio-topics { margin:0; padding-inline-start:var(--space-5) }
.studio-events { max-block-size:32rem; overflow:auto; position:relative; padding:var(--space-1) }
@media (width < 768px) {
  .studio-freshness > div { margin-inline-start:0 }
}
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
.map-library > .ui-row { align-items:end }
.map-library > .ui-row .ui-field { flex:1 1 16rem; max-inline-size:32rem }
.map-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,17rem),1fr)); gap:var(--space-4) }
.map-thumb { display:grid; place-items:center; inline-size:100%; block-size:100% }
.map-thumb canvas { object-fit:contain; inline-size:100%; block-size:100%; min-block-size:0 }
.map-branches { display:grid; grid-template-columns:minmax(0,1fr); justify-items:start; gap:var(--space-1) }
.map-branches a,.map-title a { max-inline-size:100%; gap:var(--space-2) }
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
.kraken { container:kraken / inline-size; display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-6) }
.k-bar { display:flex; flex-wrap:wrap; justify-content:space-between; gap:var(--space-4); align-items:end }
.k-bar > .ui-field { flex:0 1 13rem }
.k-nav { gap:var(--space-1) }
.k-nav > .ui-nav-link { inline-size:auto; gap:var(--space-2) }
.k-heading > :first-child { margin-inline-end:auto }
.k-stack,.kr-stack,.k-grid,.k-split,.k-library,.k-filters,.k-phases,.k-explorer-heading {
  display:grid; grid-template-columns:minmax(0,1fr);
  align-content:start; align-items:start; gap:var(--space-4) }
.kr-stack { gap:var(--space-3) }
.k-split { grid-template-columns:minmax(0,2fr) minmax(0,1fr) }
.k-library { grid-template-columns:minmax(0,1fr) minmax(0,2fr) }
.k-tree { max-block-size:48dvh; overflow:auto; position:relative; margin-block-end:var(--space-3) }
.k-tree .ui-tree [role=treeitem] { grid-template-columns:auto minmax(0,1fr); row-gap:var(--space-half) }
.k-tree .ui-tree .ui-caption { grid-column:2 }
.k-explorer-heading { grid-template-columns:auto minmax(0,1fr); align-items:center }
.k-explorer-heading .ui-toolbar { justify-content:end }
.k-grid { grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)) }
.k-filters { grid-template-columns:minmax(0,2fr) repeat(3,minmax(0,1fr)); align-items:end }
.k-form-root { border:0; margin:0; padding:0; min-inline-size:0 }
.k-form-root .ui-fieldset .ui-fieldset { padding-inline:var(--space-2) }
.kraken :is(fieldset,details,code) { max-inline-size:100% }
.kr-preview { white-space:pre-wrap; overflow-wrap:anywhere; padding:var(--space-3) }
.kr-preview[data-kind=tab_list] { text-align:center }
.kr-preview[data-kind=sidebar] { inline-size:fit-content; max-inline-size:100%; margin-inline-start:auto }
.kr-preview[data-kind=sidebar] > :first-child { text-align:center; margin-block-end:var(--space-1) }
.k-phases { grid-template-columns:repeat(auto-fit,minmax(min(100%,7rem),1fr)); gap:var(--space-2) }
.k-phases > div { padding:var(--space-2) }
.kr-compact-details { display:none; padding:var(--space-3) }
.kr-stack > article + article,.kr-stack > section + section { padding-block-start:var(--space-3); border-block-start:var(--stroke-hairline) solid var(--border) }
@container kraken (width < 56rem) {
  .k-split,.k-library { grid-template-columns:minmax(0,1fr) }
  .k-tree { max-block-size:32dvh }
  .k-filters { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .kr-wide-details { display:none }
  .kr-compact-details { display:block }
}
@container kraken (width < 40rem) {
  .k-explorer-heading { grid-template-columns:minmax(0,1fr) }
  .k-explorer-heading .ui-toolbar { justify-content:start }
  .k-form-root .ui-fieldset { padding-inline:var(--space-2) }
  .k-form-root .ui-fieldset .ui-fieldset { padding-inline:var(--space-1) }
}
@container kraken (width < 30rem) {
  .k-filters { grid-template-columns:minmax(0,1fr); gap:var(--space-3) }
  .k-bar > .ui-field { flex:1 1 100% }
  .k-nav { display:grid; inline-size:100%; grid-template-columns:repeat(2,minmax(0,1fr)) }
  .k-nav > .ui-nav-link { padding-inline:var(--space-2) }
  .k-grid,.k-split { gap:var(--space-3) }
}
.ce-picker { display:grid; gap:var(--space-2); justify-items:start } .ce-picker > .ui-field { justify-self:stretch } .ce-preview,.ce-models,.ce-workbench,.ce-findings,.ce-rig,.ce-timeline,.ce-stage { display:grid; gap:var(--space-3); min-inline-size:0 } .ce-workbench { grid-template-columns:repeat(auto-fit,minmax(min(100%,22rem),1fr)); align-items:start } .ce-canvas { inline-size:100%; max-inline-size:480px; aspect-ratio:4/3; block-size:auto; background:var(--canvas-band,var(--surface)); border:var(--stroke-strong,2px) solid var(--card-edge,var(--border)); cursor:grab; touch-action:none } .ce-canvas:active { cursor:grabbing } .ce-canvas:focus-visible { outline:2px solid var(--focus); outline-offset:2px } .ce-empty { padding:var(--space-6) var(--space-4); border:1px dashed var(--border); color:var(--muted); text-align:center } .ce-finding-list,.ce-bones { list-style:none; margin:0; padding:0; display:grid; gap:var(--space-1) } .ce-finding { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) } .ce-finding code { font-family:var(--font-mono,ui-monospace); overflow-wrap:anywhere } .ce-bones { max-block-size:18rem; overflow:auto; position:relative } .ce-bones li { padding-inline-start:calc(var(--ce-depth,0) * var(--space-4)) } .ce-bone { all:unset; cursor:pointer; display:flex; gap:var(--space-2); padding:var(--space-1) var(--space-2); border:1px solid transparent } .ce-bone:hover { border-color:var(--edge-strong,var(--border)) } .ce-bone:focus-visible { outline:2px solid var(--focus); outline-offset:2px } .ce-bones [aria-selected=true] > .ce-bone { background:var(--selected); border-color:var(--card-edge-hover,var(--border)) } .ce-transform { display:grid; grid-template-columns:max-content minmax(0,1fr); gap:var(--space-1) var(--space-3); margin:0 } .ce-transform dd { margin:0; font-family:var(--font-mono,ui-monospace) } .ce-target { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,14rem),1fr)); gap:var(--space-3) }
.ce-mob-tables { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-3); min-inline-size:0 }
.ce-mob-tables > .ui-data-scroll { max-block-size:none }
.ce-mob-tables > .ui-data-scroll caption { text-align:start }
.ce-mob-tables > .ui-data-scroll thead th { white-space:normal }
.ce-mob-tables > .ui-data-scroll :is(th,td) { padding-block:var(--space-1) }
@media (width < 768px) {
  .ce-mob-tables > .ui-data-scroll :is(th,td) { padding-inline:var(--space-2) }
}
"#;
