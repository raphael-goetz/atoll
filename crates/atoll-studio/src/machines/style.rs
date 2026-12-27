r#"
.machines { container:machines / inline-size }
.machine-work { display:grid; grid-template-columns:minmax(0,1fr); align-items:start; gap:var(--space-6) }
.machine-work > .ui-side-panel { order:-1; overflow-wrap:anywhere; inline-size:100% }
.machine-work .ui-copy-field code { white-space:pre-wrap; overflow-wrap:anywhere }
@container machines (width >= 56rem) {
    .machine-work:has(> .ui-side-panel) { grid-template-columns:minmax(0,1fr) min(42%,26.25rem) }
    .machine-work > .ui-side-panel { order:0; position:sticky; inset-block-start:var(--space-4);
        max-block-size:calc(100dvh - 6rem); overflow:auto }
}
.machine,.machine-steps { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-4); overflow-wrap:anywhere }
.machine { padding-block:var(--space-6); border-block-start:1px solid var(--border) }
.machine-budget,.machine-top,.machine-servers { display:flex; flex-wrap:wrap; gap:var(--space-2) var(--space-4); align-items:center }
.machine-budget { justify-content:space-between; margin-block-end:var(--space-4) }
.machine-servers > span,.machine-note,.machine-usage p,.machine-budget p { color:var(--muted); font-size:.8125rem }
.machine-usage { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,16rem),1fr)); gap:var(--space-4) var(--space-10) }
.machine-usage .ui-readout-label > span { font:inherit; letter-spacing:normal; text-transform:none; color:var(--text) }
.machine-usage p { margin-block-start:var(--space-2) }
.machine-steps { margin:0; padding-inline-start:var(--space-5) }
.machine-steps li > .ui-btn { display:flex; inline-size:fit-content }
"#
