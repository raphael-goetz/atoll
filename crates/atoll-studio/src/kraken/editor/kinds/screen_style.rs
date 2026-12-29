r#"
.ce-screen { justify-content:stretch; justify-items:stretch; padding:var(--space-3); min-inline-size:0 }
.ce-board { justify-self:end; inline-size:fit-content; max-inline-size:100%; min-inline-size:min(100%,13rem); background:rgb(0 0 0 / .55) }
.ce-board:has(.ce-screen-write) { inline-size:100% }
.ce-screen-line { min-inline-size:0; max-inline-size:100% }
.ce-screen-pick {
    display:block; inline-size:100%; min-block-size:2rem; padding:.25rem .75rem; border:0;
    background:transparent; color:#fff; font:400 1.125rem/1.35 var(--font-game,var(--font-body));
    text-shadow:var(--shadow-pixel-text); text-align:inherit; white-space:pre-wrap; overflow-wrap:anywhere; cursor:pointer;
}
.ce-board > .ce-screen-line:first-child { text-align:center; background:rgb(0 0 0 / .45) }
.ce-screen-pick:enabled:hover,.ce-screen-pick[aria-expanded=true] { background:var(--selected); color:var(--text); text-shadow:none }
.ce-screen-pick:disabled { cursor:default }
.ce-screen-line[data-invalid=true] > button { border-inline-start:4px solid var(--danger) }
.ce-screen-pick:focus-visible { outline:2px solid var(--focus); outline-offset:-2px }
.ce-screen-write { display:grid; gap:var(--space-2); padding:var(--space-3); text-align:start; background:var(--surface); color:var(--text) }
.ce-screen-write > * { min-inline-size:0 }
.ce-screen-write > .ui-btn { justify-self:end }
.ce-screen-tools { display:flex; flex-wrap:wrap; gap:var(--space-1); align-items:center }
.ce-chat { align-content:end; text-align:start }
.ce-chat .ce-screen-pick { background:rgb(0 0 0 / .7) }
.ce-screen .ce-screen-pick .ui-sr-only { text-shadow:none }
@media (pointer:coarse) { .ce-screen-pick { min-block-size:2.75rem } }
"#
