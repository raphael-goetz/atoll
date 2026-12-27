r#"
.ce-editor { display:grid; grid-template-columns:minmax(0,5fr) minmax(0,6fr); align-items:start; gap:var(--space-10,2.5rem) }
.ce-editor > *, .ce-models > *, .ce-designer > *, .ce-preview-column > * { min-inline-size:0; overflow-wrap:anywhere }
.ce-editor > :only-child { grid-column:1/-1 }
.ce-section > .ui-btn[aria-expanded] { justify-content:start; justify-self:stretch; inline-size:100% }
.ce-editor .ce-canvas { max-inline-size:100% }
.ce-removable { display:grid; grid-template-columns:minmax(0,1fr) auto; gap:var(--space-2); align-items:start }
.ce-removable > .ui-row { margin-block-start:var(--space-6) }
.ce-editor .ce-picture-pick { color:var(--text); background:var(--surface); border-color:var(--border) }
.ce-preview { position:relative }
.ce-picture-tools { position:absolute; inset-block-start:var(--space-2); inset-inline-end:var(--space-2); z-index:1 }
.ce-preview-tools { justify-self:end }
.ce-section + .ce-section, .ce-editor .ui-disclosure, .ce-designer .ui-disclosure, .ce-models > section + section {
    border-block-start:1px solid var(--border); padding-block-start:var(--space-4);
}
.ce-editor .ui-disclosure[open] > summary, .ce-models .ui-disclosure[open] > summary,
.ce-designer .ui-disclosure[open] > summary { margin-block-end:var(--space-3) }
.ce-editor .ui-fieldset, .ce-designer .ui-fieldset { padding:0; border:0 }
.ce-editor .ui-fieldset .ui-fieldset, .ce-designer .ui-fieldset .ui-fieldset {
    border-inline-start:1px solid var(--border); padding-inline:var(--space-3) 0;
}
.ce-editor .ui-fieldset > legend, .ce-designer .ui-fieldset > legend {
    text-transform:none; font:600 .9375rem/1.5 var(--font-body); letter-spacing:normal;
    padding:0; margin-block-end:var(--space-2);
}
.ce-tooltip { font:600 1.125rem/1.5 var(--font-body) }
.ce-tooltip:empty { display:none }
.ce-tooltip > div { font-size:.9375rem; font-weight:400 }
.ce-still, .ce-history-picture {
    display:grid; place-items:center; align-content:center; gap:var(--space-3); padding:var(--space-4);
    min-block-size:14rem; background:var(--canvas-band); overflow-wrap:anywhere;
}
.ce-history-picture { inline-size:min(100%,16rem) }
.ce-still .k-picture, .ce-history-picture .k-picture { inline-size:min(100%,13rem); block-size:auto }
.ce-still .k-picture canvas, .ce-history-picture .k-picture canvas { width:min(12rem,100%); height:auto; image-rendering:pixelated }
.ce-models .ce-target, .ce-models .ce-workbench { gap:var(--space-4) }
.ce-models .ce-workbench { margin-block:var(--space-3) }
.ce-models .ce-target, .ce-models .ce-rig, .ce-models .ce-timeline, .ce-models .ce-preview { min-inline-size:0 }
.ce-preview-column .ce-stage { grid-template-columns:minmax(0,1fr) }
.ce-models .ce-stage, .ce-models .ce-workbench .ce-canvas { max-inline-size:100% }
.ce-editor .ui-disclosure > summary, .ce-models .ui-disclosure > summary, .ce-designer .ui-disclosure > summary {
    cursor:pointer; padding-block:var(--space-2); color:var(--text); min-block-size:2rem;
}
@container kraken (max-width:48rem) {
    .ce-editor { grid-template-columns:minmax(0,1fr); gap:var(--space-6) }
}
@media (pointer:coarse) {
    .ce-editor .ui-disclosure > summary, .ce-models .ui-disclosure > summary, .ce-designer .ui-disclosure > summary { min-block-size:2.75rem }
}
"#
