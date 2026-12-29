r#"
.ui-shell:has(~ .tern-dock) { inline-size:calc(100% - min(35%,26.25rem)) }
.tern-dock { position:fixed; inset-block:0; inset-inline-end:0; inline-size:min(35%,26.25rem); background:var(--canvas-band); overflow:auto; overscroll-behavior:contain }
.ui .tern-dock .ui-side-panel { display:grid; gap:var(--space-5); grid-template-columns:minmax(0,1fr); min-block-size:100%; align-content:start; overflow-wrap:anywhere }
.tern-starters { display:grid; justify-items:start }
.tern-starters .ui-btn { white-space:normal; text-align:start; height:auto; min-block-size:2.5rem }
.tern-dock pre { white-space:pre-wrap; overflow-wrap:anywhere }
.tern-proposal { border-block-start:1px solid var(--border); padding-block-start:var(--space-4) }
@media (width < 960px) {
  .ui-shell:has(~ .tern-dock) { inline-size:100%; block-size:50dvh }
  .tern-dock { position:relative; inline-size:100%; block-size:50dvh; border-block-start:1px solid var(--border) }
  .ui .tern-dock .ui-side-panel { inline-size:100% }
}
"#
