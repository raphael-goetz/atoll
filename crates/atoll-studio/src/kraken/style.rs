concat!(
    r#"
.kraken { container:kraken / inline-size; display:grid; grid-template-columns:minmax(0,1fr);
  align-content:start; gap:var(--space-6); overflow-wrap:anywhere }
.kraken > :is(.ui-page-head,.ui-page-tabs) { margin-block-end:0 }
.kraken .ui-page-head > div { min-inline-size:0 }
.kraken :is(h2,h3) { font:400 1.75rem/1.1 var(--font-display); letter-spacing:normal }
.kraken :is(fieldset,details,code) { max-inline-size:100% }
.kraken :is(.ui-field-help,.ui-field-error,.ui-caption) { font:400 .8125rem/1.5 var(--font-body); letter-spacing:normal }
.k-heading > :first-child { margin-inline-end:auto }
.k-stack,.kr-stack,.k-grid,.k-split,.k-phases,.k-shelf,.k-shelf-body,.k-advanced {
  display:grid; grid-template-columns:minmax(0,1fr); min-inline-size:0;
  align-content:start; align-items:start; gap:var(--space-4) }
.kr-stack { gap:var(--space-3) }
.kraken :is(.k-stack,.kr-stack,.k-grid,.ce-preview,.ce-models,.ce-upload,.ce-picker,.ce-stage) > .ui-btn { justify-self:start }
.k-split { grid-template-columns:minmax(0,2fr) minmax(0,1fr) }
.k-grid { grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)) }
.k-form-root { border:0; margin:0; padding:0; min-inline-size:0 }
.k-form-root .ui-fieldset .ui-fieldset { padding-inline:var(--space-2) }
.kr-preview { white-space:pre-wrap; overflow-wrap:anywhere; padding:var(--space-3) }
.kr-preview[data-kind=tab_list] { text-align:center }
.kr-preview[data-kind=sidebar] { inline-size:fit-content; max-inline-size:100%; margin-inline-start:auto }
.kr-preview[data-kind=sidebar] > :first-child { text-align:center; margin-block-end:var(--space-1) }
.k-phases { grid-template-columns:repeat(auto-fit,minmax(min(100%,7rem),1fr)); gap:var(--space-2) }
.k-phases > div { padding:var(--space-2) }
.kr-compact-details { display:none; padding:var(--space-3) }
.kr-stack > article + article,.kr-stack > section + section { padding-block-start:var(--space-3); border-block-start:1px solid var(--border) }
.k-shelf { grid-template-columns:12.5rem minmax(0,1fr); column-gap:2.25rem }
.k-shelf:not(:has(.k-kinds)) { grid-template-columns:minmax(0,1fr) }
.k-kinds { display:grid; align-content:start; min-inline-size:0 }
.k-kinds .k-kind { position:relative; display:flex; align-items:center; justify-content:space-between;
  gap:var(--space-2); min-block-size:2.25rem; padding:.375rem .75rem; color:var(--text);
  font:400 .9375rem/1.5 var(--font-body); letter-spacing:normal; cursor:pointer }
.k-kind input { position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%) }
.k-kind-count { color:var(--muted); font-variant-numeric:tabular-nums }
.k-kinds .k-kind:hover { background:var(--canvas-band); text-decoration:underline }
.k-kinds .k-kind:has(:checked) { background:var(--raised); font-weight:600 }
.k-kinds .k-kind:has(:focus-visible) { outline:2px solid var(--focus); outline-offset:-2px }
.k-collection { display:grid; min-inline-size:0; gap:var(--space-2) }
.k-collection + .k-collection { margin-block-start:var(--space-2) }
.k-collection > h2 { margin:0; font:500 .9375rem/1.5 var(--font-body); color:var(--muted) }
.k-collection > h2 > span { margin-inline-start:.25rem; font-size:.8125rem; font-variant-numeric:tabular-nums }
.k-shelf-body > .ui-btn { justify-self:start }
.k-shelf-body { row-gap:1.125rem }
.k-library-tools,.k-type-line { display:flex; align-items:center; flex-wrap:wrap; gap:.625rem }
.k-library-tools > .ui-field { flex:0 1 18.75rem; min-inline-size:0; max-inline-size:100% }
.k-library-tools > .ui-field > label { position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%); white-space:nowrap }
.k-library-tools > .ui-field .ui-field-box { min-block-size:2.25rem }
.k-library-tools > .ui-field :is(input,select) { font:400 .9375rem/1.5 var(--font-body) }
.k-library-tools > .ui-btn:first-of-type { margin-inline-start:auto }
.k-advanced { flex:1 0 100%; padding-block:var(--space-4); border-block:1px solid var(--border) }
.k-advanced summary { cursor:pointer; padding-block:.5rem }
.k-type-line { min-block-size:3.25rem; padding-block:var(--space-2); border-block-end:1px solid var(--card-edge) }
.k-type-line { position:relative }
.k-type-line > a { margin-inline-end:auto; font-weight:600 }
.k-type-line > .ui-field { position:relative }
.k-type-line > a::after, .k-plain a::after { content:""; position:absolute; inset:0 }
.k-type-line > .ui-field { max-inline-size:100% }
.k-cards { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,9.5rem),1fr)); gap:var(--space-4) }
.k-cards .ui-thing { --pad:.875rem; gap:.125rem; padding-block-end:1rem }
.k-cards .ui-thing-picture { aspect-ratio:auto; block-size:6.875rem; margin-block-end:0 }
.k-cards .ui-thing h3 { font:700 .9375rem/1.5 var(--font-body); letter-spacing:normal }
.k-initial { font:400 3rem/1 var(--font-display); color:var(--muted) }
.k-picture { display:grid; place-items:center; max-inline-size:100%; text-align:center }
.k-picture canvas { inline-size:min(100%,6rem); block-size:auto; image-rendering:pixelated }
.k-plain { border-collapse:collapse; text-align:start; inline-size:100%; table-layout:fixed }
.k-plain :is(th,td) { text-align:inherit; border-block-end:1px solid var(--card-edge); padding:.75rem .5rem .75rem 0 }
.k-plain tbody tr { position:relative; block-size:3.25rem }
.k-plain tr:hover,.k-type-line:hover { background:var(--canvas-band) }
.k-plain tbody td { color:var(--muted) }
.k-plain a { display:inline-flex; align-items:center; min-block-size:2rem; color:var(--text); text-decoration:none }
.k-plain a:hover { text-decoration:underline }
.k-plain .k-row-more { inline-size:4rem; text-align:end; padding-inline-end:.25rem }
.k-row-more .ui-menu-root { position:relative; z-index:1 }
.k-row-more .ui-menu-root:focus-within { z-index:2 }
@container kraken (width < 56rem) {
  .k-split { grid-template-columns:minmax(0,1fr) }
  .k-shelf { grid-template-columns:11rem minmax(0,1fr); column-gap:var(--space-5) }
  .kr-wide-details { display:none }
  .kr-compact-details { display:block }
}
@container kraken (width < 42rem) {
  .k-shelf { grid-template-columns:minmax(0,1fr) }
  .k-kinds { display:flex; flex-wrap:wrap }
  .k-kinds > * { flex:1 1 auto }
  .k-kinds .k-kind { justify-content:start; padding-inline:.5rem }
  .k-form-root .ui-fieldset { padding-inline:var(--space-2) }
  .k-form-root .ui-fieldset .ui-fieldset { padding-inline:var(--space-1) }
  .k-library-tools > .ui-field { flex-grow:1 }
  .k-cards { grid-template-columns:repeat(auto-fill,minmax(min(100%,8.5rem),1fr)); gap:var(--space-3) }
}
@container kraken (width < 30rem) {
  .k-grid,.k-split,.k-advanced { gap:var(--space-3) }
}
@media (pointer:coarse) {
  .k-kinds .k-kind,.k-advanced summary,.k-plain a { min-block-size:2.75rem }
}
@media (forced-colors:active) {
  .k-kinds .k-kind:has(:checked) { outline:2px solid Highlight; outline-offset:-2px }
}
.ce-picker { display:grid; gap:var(--space-2); justify-items:start } .ce-picker > .ui-field { justify-self:stretch } .ce-preview,.ce-models,.ce-workbench,.ce-findings,.ce-rig,.ce-timeline,.ce-stage { display:grid; gap:var(--space-3); min-inline-size:0 } .ce-workbench { grid-template-columns:repeat(auto-fit,minmax(min(100%,22rem),1fr)); align-items:start } .ce-canvas { inline-size:100%; max-inline-size:480px; aspect-ratio:4/3; block-size:auto; background:var(--canvas-band,var(--surface)); border:var(--stroke-strong,2px) solid var(--card-edge,var(--border)); cursor:grab; touch-action:none } .ce-canvas:active { cursor:grabbing } .ce-canvas:focus-visible { outline:2px solid var(--focus); outline-offset:2px } .ce-empty { padding:var(--space-6) var(--space-4); border:1px dashed var(--border); color:var(--muted); text-align:center } .ce-finding-list,.ce-bones { list-style:none; margin:0; padding:0; display:grid; gap:var(--space-1) } .ce-finding { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) } .ce-finding code { font-family:var(--font-mono,ui-monospace); overflow-wrap:anywhere } .ce-bones { max-block-size:18rem; overflow:auto; position:relative } .ce-bone { all:unset; cursor:pointer; display:flex; gap:var(--space-2); padding:var(--space-1) var(--space-2); border:1px solid transparent } .ce-bone:hover { border-color:var(--edge-strong,var(--border)) } .ce-bone:focus-visible { outline:2px solid var(--focus); outline-offset:2px } .ce-bones [aria-selected=true] > .ce-bone { background:var(--selected); border-color:var(--card-edge-hover,var(--border)) } .ce-transform { display:grid; grid-template-columns:max-content minmax(0,1fr); gap:var(--space-1) var(--space-3); margin:0 } .ce-transform dd { margin:0; font-family:var(--font-mono,ui-monospace) } .ce-target { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,14rem),1fr)); gap:var(--space-3) }
.ce-mob-tables { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-3); min-inline-size:0 }
.ce-mob-tables > .ui-data-scroll { max-block-size:none }
.ce-mob-tables > .ui-data-scroll caption { text-align:start }
.ce-mob-tables > .ui-data-scroll thead th { white-space:normal }
.ce-mob-tables > .ui-data-scroll :is(th,td) { padding-block:var(--space-1) }
@media (width < 768px) {
  .ce-mob-tables > .ui-data-scroll :is(th,td) { padding-inline:var(--space-2) }
}
"#,
    include!("editor/style.rs"),
    include!("editor/kinds/grid_style.rs"),
    include!("editor/kinds/screen_style.rs"),
    include!("editor/kinds/hud/style.rs"),
    include!("editor/kinds/font_style.rs"),
    include!("review/style.rs"),
    include!("packs/style.rs"),
)
