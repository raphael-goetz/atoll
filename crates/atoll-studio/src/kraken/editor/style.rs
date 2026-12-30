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
.ce-kinds { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,14rem),1fr)); gap:var(--space-2) }
.ce-kind,.ce-choice { display:flex; align-items:center; gap:var(--space-3); min-block-size:2.75rem; padding:var(--space-2) var(--space-3);
    color:var(--text); background:var(--surface); border:1px solid var(--border); font:inherit; text-align:start; cursor:pointer }
.ce-kind:hover,.ce-choice:hover { background:var(--canvas-band) }
.ce-choice[aria-pressed=true] { box-shadow:inset 3px 0 var(--series-1) }
.ce-kind > span { display:grid; min-inline-size:0 }
.ce-choice > span:nth-child(2) { flex:1; min-inline-size:0; overflow-wrap:anywhere }
.ce-choices { position:relative; display:grid; gap:var(--space-1); max-block-size:24rem; overflow:auto }
.ce-look { display:grid; place-items:center; flex:none; inline-size:2rem; block-size:2rem; overflow:hidden }
.ce-look .k-picture canvas, .ce-look .map-picture { inline-size:2rem; block-size:2rem; object-fit:contain }
.ce-between { justify-content:space-between }
.ce-group { gap:var(--space-3) }
.ce-text-tools[hidden] { display:none }
.ce-row { display:flex; align-items:start; gap:var(--space-2) }
.ce-row-body { flex:1; min-inline-size:0 }
.ce-row-tools { display:flex; flex:none; margin-block-start:var(--space-6) }
.ce-row[data-lifted=true] { opacity:.5 }
.ce-grip { cursor:grab; color:var(--muted); margin-block-start:var(--space-6); padding:.5rem .25rem; user-select:none }
.ce-point { display:grid; grid-template-columns:repeat(3,minmax(0,1fr)); gap:var(--space-2) }
.ce-sky { display:grid; place-content:center; justify-items:center; gap:.125rem; min-block-size:20rem; padding:var(--space-5);
    color:#fff; background:linear-gradient(#0b1026,#25305c 72%,#1d2a22 72%,#141d18); overflow:hidden }
.ce-floating { padding:.125rem .5rem; border:0; color:inherit; background:rgb(0 0 0 / .35); font:400 1.125rem/1.4 var(--font-game,var(--font-body)); cursor:pointer; max-inline-size:100%; overflow-wrap:anywhere }
.ce-floating:hover { background:rgb(0 0 0 / .6) }
.ce-stand { align-content:end; padding-block-end:var(--space-6) }
.ce-figure canvas { inline-size:8rem; block-size:16rem; image-rendering:pixelated }
.ce-editor[data-kind="atoll.npc"] { grid-template-columns:minmax(0,3fr) minmax(0,5fr) minmax(0,4fr); gap:var(--space-6) }
.ce-editor[data-kind="atoll.npc"] > .ce-talk-column { grid-column:2; grid-row:1 }
.ce-talk-column { border:0; padding:0; margin:0 }
.ce-step { display:grid; gap:var(--space-2) }
.ce-step h5 { margin:0; color:var(--muted); font:500 .875rem/1.5 var(--font-body) }
.ce-step[data-depth="1"] { margin-inline-start:var(--space-3) }
.ce-step[data-depth="2"] { margin-inline-start:var(--space-5) }
.ce-step[data-depth="3"],.ce-step[data-depth="4"] { margin-inline-start:var(--space-6) }
.ce-bubble { justify-self:start; max-inline-size:100%; padding:var(--space-3); color:var(--text); background:var(--canvas-band);
    border:1px solid var(--border); font:inherit; text-align:start; overflow-wrap:anywhere; cursor:pointer }
.ce-answer { display:flex; flex-wrap:wrap; gap:var(--space-2); margin:0; margin-inline-start:var(--space-5) }
@container kraken (max-width:64rem) {
    .ce-editor[data-kind="atoll.npc"] { grid-template-columns:minmax(0,2fr) minmax(0,3fr) }
    .ce-editor[data-kind="atoll.npc"] > .ce-talk-column { grid-column:1/-1; grid-row:auto }
}
@container kraken (max-width:48rem) {
    .ce-editor,.ce-editor[data-kind="atoll.npc"] { grid-template-columns:minmax(0,1fr); gap:var(--space-6) }
}
@container kraken (max-width:32rem) {
    .ce-row { flex-wrap:wrap }
    .ce-row-tools { flex-basis:100%; justify-content:end; margin-block-start:0 }
}
@media (pointer:coarse) {
    .ce-editor .ui-disclosure > summary, .ce-models .ui-disclosure > summary, .ce-designer .ui-disclosure > summary { min-block-size:2.75rem }
}
"#
