r#"
.machines { container:machines / inline-size }
.machine-lines { display:grid; grid-template-columns:minmax(0,1fr); gap:.5rem }
.machine-lines .machine-line { min-block-size:4.5rem }
.machine-lines .machine-line[role=status] { border-color:transparent }
.machine-line { display:grid; grid-template-columns:minmax(7rem,1fr) repeat(2,minmax(8rem,1fr)) minmax(12rem,1.8fr); gap:.75rem 2rem; padding:.75rem 0; align-items:center; color:var(--text); text-decoration:none; overflow-wrap:anywhere; border-bottom:1px solid var(--border) }
.machine-line:hover,.machine-line:focus-visible { background:var(--canvas-band) }
.machine-line:is(:hover,:focus-visible) strong,.machine-room > span { color:var(--accent); text-decoration:underline }
.machine-line .ui-readout-track { block-size:.375rem }
.machine-line .ui-readout-label > span { font:var(--type-caption); letter-spacing:normal; text-transform:none; color:var(--text) }
.machine-room,.machine-sample { color:var(--muted); font:var(--type-caption) }
.machine-room { text-align:end; grid-column:-2/-1 }
.machine-sample { grid-column:span 2 }
@media (max-width:62rem) {
    .machine-lines .machine-line { min-block-size:8.5rem }
    .machine-line { grid-template-columns:repeat(2,minmax(0,1fr)); gap:.625rem 1rem }
    .machine-line > strong,.machine-room { grid-column:1/-1; text-align:start }
}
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
