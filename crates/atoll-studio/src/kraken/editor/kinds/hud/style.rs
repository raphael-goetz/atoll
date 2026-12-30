r#"
.ce-hud {
    position:relative; isolation:isolate; container-type:inline-size; aspect-ratio:16/9;
    overflow:hidden; background:linear-gradient(#101626,#25304a 64%,#182c31 64%,#0d191e);
    border-radius:var(--radius-2); color:#fff;
}
.ce-hud::before {
    content:""; position:absolute; bottom:2%; left:22%; right:22%; height:9%;
    background:repeating-linear-gradient(90deg, #abb6c773 0 1px, transparent 1px calc(100% / 9)),#03081488;
    border:1px solid #abb6c773;
}
.ce-hud-guide { position:absolute; left:0; right:0; border-top:1px dashed #ffffff47 }
.ce-hud-run {
    position:absolute; color:#fff; font-family:var(--font-game,var(--font-body)); line-height:1;
    white-space:pre; text-shadow:var(--shadow-pixel-text); border:0; background:transparent;
    padding:0; margin:0; min-inline-size:.25em; min-block-size:1em; cursor:grab; touch-action:none;
    user-select:none;
}
.ce-hud-run > * {pointer-events:none}
.ce-hud-run > canvas {display:block; block-size:1em; inline-size:auto; max-inline-size:none}
.ce-hud-run[aria-pressed=true] {outline:1px dashed #fff; outline-offset:2px}
.ce-hud-run:enabled:hover,.ce-hud-run:focus-visible {outline:2px solid #fff; outline-offset:2px}
.ce-hud-run:active {cursor:grabbing}
.ce-hud-run:disabled {cursor:default}
"#
