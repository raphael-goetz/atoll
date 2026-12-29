r#"
.ce-editor:is([data-kind="atoll.menu"],[data-kind="atoll.kit"]) {
    grid-template-columns:minmax(0,3fr) minmax(0,2fr);
}
.ce-editor[data-kind="atoll.menu"] .ce-preview-column > .ui-tabs { display:flex; flex-direction:column }
.ce-editor[data-kind="atoll.menu"] .ce-preview-column > .ui-tabs > .ui-tablist { order:1 }
.ce-chest {
    display:grid; grid-template-columns:minmax(0,1fr); gap:.5rem;
    color:#25252b; background:#c9c9cd; border:4px solid; border-color:#fafafa #535359 #535359 #fafafa;
    padding:clamp(.375rem,1.25cqi,1rem);
}
.ce-chest-title,.ce-inventory-label { font:400 1.375rem/1.1 var(--font-game,var(--font-display)); color:inherit; text-align:start }
.ce-chest-title { padding:0; border:0; background:none; cursor:pointer; overflow-wrap:anywhere; min-block-size:2rem }
.ce-board { display:grid; grid-template-columns:minmax(0,1fr); gap:2px }
.ce-inventory-label:not(:first-child) { margin-block-start:.75rem }
.ce-grid-line { display:grid; grid-template-columns:repeat(9,minmax(0,1fr)); gap:2px }
.ce-square { position:relative; min-inline-size:0 }
.ce-cell {
    position:relative; display:grid; place-items:center; inline-size:100%; aspect-ratio:1;
    cursor:pointer; background:#919197; color:#16161a; padding:0; border:3px solid;
    border-color:#44444a #fafafa #fafafa #44444a;
}
.ce-cell[draggable=true] { cursor:grab }
.ce-cell:hover { background:#bcbcc2 }
.ce-cell[aria-pressed=true] { border-color:#103a86; background:#bcd8ff; box-shadow:inset 0 0 0 2px #fff }
.ce-cell[data-held=true] { border-style:dashed; border-color:#202028 }
.ce-cell:focus-visible,.ce-chest-title:focus-visible { z-index:1; outline:3px solid #071c43; outline-offset:0 }
.ce-cell-art { position:absolute; inset:8%; display:grid; place-items:center; pointer-events:none; overflow:hidden }
.ce-cell-art :is(.k-picture,canvas,.ui-icon) { inline-size:100%; block-size:100%; max-inline-size:100%; image-rendering:pixelated }
.ce-cell-art .ui-icon { inline-size:78%; block-size:78% }
.ce-cell-hint { inset:14%; color:#36363e }
.ce-count { position:absolute; inset-inline-end:0; inset-block-end:0; padding:0 .15rem; background:#202028; color:white; font:400 1.125rem/1 var(--font-display) }
.ce-hover {
    display:none; position:absolute; z-index:20; inset-block-start:90%; inset-inline-start:0;
    background:#140d20; border:2px solid #986dc6; color:#fff; padding:.5rem .75rem;
    inline-size:max-content; max-inline-size:min(15rem,450%); overflow-wrap:anywhere;
    font:400 1rem/1.4 var(--font-game,var(--font-body)); pointer-events:none;
}
.ce-square:nth-child(n+6) .ce-hover { inset-inline-start:auto; inset-inline-end:0 }
.ce-square:hover .ce-hover,.ce-square:has(:focus-visible) .ce-hover { display:block }
.ce-chest:has([data-held=true]) .ce-hover { display:none }
.ce-inventory { min-inline-size:0; padding:.25rem }
.ce-inventory .ce-chest { min-inline-size:16.5rem }
.ce-chest .ui-field-help { color:#303037 }
.ce-opener { display:inline-flex; align-items:center; gap:.25rem }
.ce-opener .ce-cell-art { position:static; inline-size:1.75rem; block-size:1.75rem }
.ce-bitmap { inline-size:3rem; block-size:3rem; overflow:hidden }
.ce-bitmap canvas { inline-size:100%; block-size:100%; image-rendering:pixelated }
@container kraken (max-width:48rem) {
    .ce-editor:is([data-kind="atoll.menu"],[data-kind="atoll.kit"]) { grid-template-columns:minmax(0,1fr) }
    .ce-cell { border-width:2px }
}
@container kraken (max-width:17.5rem) {
    .ce-inventory { position:relative; overflow-x:auto }
}
@media (forced-colors:active) {
    .ce-cell[aria-pressed=true] { border-color:Highlight }
    .ce-cell:focus-visible { outline-color:Highlight }
}
"#
