concat!(r#"
.studio-console { display:grid; gap:var(--space-6); min-inline-size:0; overflow-wrap:anywhere; grid-template-columns:minmax(0,1fr) }
.studio-console .ui-code-scroll { max-block-size:32rem }
.studio-catalog { display:grid; gap:var(--space-3); grid-template-columns:minmax(0,1fr) }
.studio-catalog > .ui-field { max-inline-size:36rem }
.op-groups { columns:19rem; column-gap:var(--space-6) }
.op-group { break-inside:avoid; border-top:1px solid var(--border) }
.op-group[open] { column-span:all; margin-block-end:var(--space-4) }
.op-group summary { padding-block:var(--space-3); cursor:pointer; font-weight:600 }
.op-group summary span { margin-inline-start:var(--space-3); color:var(--muted) }
.op-entry { display:grid; inline-size:100%; grid-template-columns:repeat(auto-fit,minmax(min(100%,17rem),1fr)); gap:var(--space-2); color:var(--text); background:transparent; border:none; border-top:1px solid var(--border); text-align:start; cursor:pointer; font:inherit; padding:var(--space-3) }
.op-entry code { color:var(--accent); overflow-wrap:anywhere }
.op-entry:hover, .op-group summary:hover { background:var(--raised) }
.op-form,.op-examples { max-inline-size:48rem }
.op-examples { border-block-start:1px solid var(--border); padding-block-start:var(--space-4) }
.op-examples[open] summary { margin-block-end:var(--space-4) }
.op-result { min-inline-size:0 }
"#, include!("../assistant/style.rs"), include!("../settings/style.rs"))
