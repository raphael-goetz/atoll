r#"
.server-console .ui-pane:not(:fullscreen) { border:0; background:var(--canvas) }
.server-console .ui-pane:not(:fullscreen) :is(.ui-pane-bar,.ui-pane-foot) {
    background:var(--canvas); padding-inline:0;
}
.server-console .ui-pane:not(:fullscreen) .ui-pane-heading :is(.ui-connection,.ui-pane-meta) { display:none }
.server-console :is(.ui-pane-field,.ui-pane-filters .ui-field label,.ui-log-level) {
    font:inherit; letter-spacing:normal; text-transform:none;
}
.server-console .server-commands[data-history=false] .ui-pane:not(:fullscreen) > :not(.ui-pane-foot) { display:none }
.server-console .server-commands[data-history=false] .ui-pane-jump { display:none }
.server-console .server-commands .ui-pane:not(:fullscreen) .ui-pane-body { min-block-size:0; max-block-size:25dvh }
.server-console .server-commands .ui-pane-foot { border-block-start:0 }
.server-console .server-commands .ui-console-draft {
    max-inline-size:100%; min-block-size:2.25rem; max-block-size:10rem;
    field-sizing:content; padding-block:.375rem;
}
.server-console .server-commands .ui-pane-foot > .ui-btn { min-block-size:2.25rem }
.server-log[data-filter=false] .ui-pane:not(:fullscreen) > .ui-pane-header { display:none }
.server-log .ui-pane-header { border:0 }
.server-log .ui-pane-heading h3 { font:var(--type-caption); color:var(--muted) }
.server-log-find { padding-block:0 .75rem }
.server-log-find label { flex:1 1 11rem; flex-wrap:nowrap }
.server-log-find input { flex:auto; min-block-size:2.25rem }
.server-log-options { display:grid; gap:.75rem; padding-block:.5rem 1rem }
.server-log-options .ui-row { align-items:end }
.server-log-options p { color:var(--muted); font-size:.875rem; margin:0 }
.server-log .server-log-lines {
    min-block-size:14rem; block-size:calc(100dvh - 26rem); max-block-size:none; padding:.5rem 0;
    border-block:1px solid var(--border); overflow-anchor:none; min-inline-size:0;
}
.server-log .ui-pane:fullscreen { padding:1rem }
.server-log-line {
    display:grid; grid-template-columns:max-content minmax(0,1fr); gap:1rem; align-items:baseline;
    text-align:start; font:inherit; user-select:text; cursor:pointer; color:var(--text);
    box-sizing:border-box; inline-size:100%; min-inline-size:0; white-space:pre-wrap; overflow-wrap:anywhere;
    border:0; background:transparent; min-block-size:1.75rem; padding:.25rem .5rem;
}
.server-log-line time { white-space:nowrap; color:var(--muted); font-variant-numeric:tabular-nums }
.server-log-line > span { min-inline-size:0 }
.server-log-line[data-long=wide] > span { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; overflow:hidden }
.server-log-more { display:block; margin-inline-start:5.75rem; padding:.125rem 0 .375rem; border:0; background:none; font:400 .8125rem/1.45 var(--font-body);
    color:var(--accent); cursor:pointer; text-decoration:underline }
.server-log-more[data-long=narrow] { display:none }
.server-log-plain { grid-column:1 / -1 }
.server-log-line strong[data-level=Warning] { color:var(--warning) }
.server-log-line strong[data-level=Error] { color:var(--danger) }
.server-log-line:hover,.server-log-line[data-match=true] { background:var(--canvas-band) }
.server-log-line:focus-visible { outline:2px solid var(--focus); outline-offset:-2px }
.server-log-lines[data-wrap=false] .server-log-line { min-inline-size:100%; inline-size:max-content; white-space:pre }
.server-log-nav { padding-block:.5rem }
@container ui-pane (width < 30rem) {
    .server-log-line { gap:.5rem; padding-inline:0 }
    .server-log-line[data-long=narrow] > span { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; overflow:hidden }
    .server-log-more,.server-log-more[data-long=narrow] { display:block; min-block-size:2.75rem; margin-inline-start:4.75rem }
    .server-log .server-log-lines { block-size:calc(100dvh - 28rem) }
}
@media (pointer:coarse) { .server-log-line { min-block-size:2.75rem } }
"#
