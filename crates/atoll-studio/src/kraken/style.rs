r#"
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
"#
