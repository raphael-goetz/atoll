r#"
.kr-publication { display:grid; gap:var(--space-6); grid-template-columns:minmax(0,1fr); overflow-wrap:anywhere }
.kr-publication > section + section,.kr-version { border-block-start:1px solid var(--border); padding-block-start:var(--space-5) }
.kr-publication :is(h2,h3) { margin:0 }
.kr-publication .ui-field { max-inline-size:36rem }
.kr-publication > .ui-btn { justify-self:start }
.kr-comparison { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr)); gap:var(--space-4) }
.kr-comparison > div { min-inline-size:0; display:grid; align-content:start; gap:var(--space-2) }
.kr-comparison :is(img,canvas,svg) { max-inline-size:100%; max-block-size:6rem; object-fit:contain; object-position:left }
.kr-comparison p { white-space:pre-wrap; overflow-wrap:anywhere }
.kr-subtle { color:var(--muted); font:normal .8125rem/1.5 var(--font-body) }
.kr-list-line { padding-block:var(--space-3); border-block-end:1px solid var(--border); align-items:center }
.kr-list-line > :first-child { margin-inline-end:auto }
.kr-version > .ui-row { align-items:center }
.kr-version > .ui-row > :first-child { margin-inline-end:auto }
"#
