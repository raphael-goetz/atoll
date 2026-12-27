r#"
.studio-console { container:studio-console / inline-size }
.studio-console-layout { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; gap:var(--space-4) }
.studio-console-body { padding:var(--space-4) }
.studio-console .ui-code-scroll { max-block-size:32rem }
.studio-fullscreen-result { display:none }
:fullscreen .studio-fullscreen-result { display:block }
.studio-catalog > .ui-pane:not(:fullscreen) { display:none }
.studio-operation-list { max-block-size:50dvh; overflow:auto; position:relative; padding:var(--space-1); margin:calc(-1 * var(--space-1)) }
.studio-catalog :fullscreen .studio-operation-list { max-block-size:none }
@container studio-console (width >= 68rem) {
  .studio-console-layout:has(.studio-catalog) { grid-template-columns:18rem minmax(0,1fr) }
  .studio-catalog > .ui-pane:not(:fullscreen) { display:block }
  .studio-catalog > .ui-field { display:none }
}
"#
