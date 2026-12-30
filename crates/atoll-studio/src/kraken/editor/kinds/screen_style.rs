r#"
.ce-screen { justify-content:stretch; justify-items:stretch; padding:var(--space-3); min-inline-size:0 }
.ce-scoreboard { justify-self:end; inline-size:fit-content; max-inline-size:100%; min-inline-size:min(100%,13rem); background:rgb(0 0 0 / .55) }
.ce-scoreboard:has(.ce-screen-write) { inline-size:100% }
.ce-screen-line { min-inline-size:0; max-inline-size:100% }
.ce-screen-pick {
    display:block; inline-size:100%; min-block-size:2rem; padding:.25rem .75rem; border:0;
    background:transparent; color:#fff; font:400 1.125rem/1.35 var(--font-game,var(--font-body));
    text-shadow:var(--shadow-pixel-text); text-align:inherit; white-space:pre-wrap; overflow-wrap:anywhere; cursor:pointer;
}
.ce-scoreboard > .ce-screen-line:first-child { text-align:center; background:rgb(0 0 0 / .45) }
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
.ce-roster { align-content:start; text-align:center; gap:var(--space-1) }
.ce-roster .ce-screen-pick { background:rgb(0 0 0 / .65) }
.ce-player { display:flex; text-align:start; align-items:center; gap:.625rem; padding:.25rem; background:rgb(255 255 255 / .08) }
.ce-player + .ce-player { margin-block-start:2px }
.ce-player::before { content:""; inline-size:1.125rem; block-size:1.125rem; flex:none;
    background:linear-gradient(to bottom,#272335 30%,transparent 30%),linear-gradient(to right,#dbad79 22%,#302733 22% 38%,#dbad79 38% 62%,#302733 62% 78%,#dbad79 78%) center/100% 20% no-repeat,#dbad79 }
.ce-player:nth-child(2)::before { filter:hue-rotate(135deg) }
.ce-player:nth-child(3)::before { filter:hue-rotate(270deg) }
.ce-player::after { content:""; margin-inline-start:auto; inline-size:1rem; block-size:1rem; flex:none;
    background:linear-gradient(#6ff597,#6ff597) bottom left/20% 30% no-repeat,linear-gradient(#6ff597,#6ff597) bottom center/20% 60% no-repeat,linear-gradient(#6ff597,#6ff597) bottom right/20% 90% no-repeat }
.ce-ranks .ce-row { align-items:center }
.ce-ranks .ce-row-tools,.ce-ranks .ce-grip { margin-block-start:0 }
.ce-screen .ce-screen-pick .ui-sr-only { text-shadow:none }
@media (pointer:coarse) { .ce-screen-pick { min-block-size:2.75rem } }
"#
