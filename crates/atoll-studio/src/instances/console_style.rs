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
.server-console .server-commands .ui-console-draft { max-inline-size:100% }
.server-console .server-log-options { color:var(--muted); font-size:.8125rem }
.server-console .server-log-options summary { cursor:pointer; padding-block:.5rem }
.server-console .server-log-options .ui-row { color:var(--text); align-items:end }
"#
