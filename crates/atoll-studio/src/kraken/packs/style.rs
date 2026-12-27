r#"
.k-packs { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-6); overflow-wrap:anywhere }
.k-pack-options { display:flex; flex-wrap:wrap; gap:var(--space-4); align-items:end }
.k-pack-options .ui-field { flex:1 1 11rem; max-inline-size:22rem; min-inline-size:0 }
.k-pack-options .ui-field:nth-last-child(2) { flex-basis:16rem }
.k-pack-result { display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:var(--space-3) }
.k-pack-section { border-block-start:1px solid var(--border); padding-block-start:var(--space-5) }
.k-pack-history { list-style:none; margin:0; padding:0 }
.k-pack-history > li { border-block-end:1px solid var(--border); padding-block:var(--space-3) }
.k-pack-history > li:last-child { border-block-end:0 }
.k-pack-info { display:flex; flex-wrap:wrap; gap:var(--space-2) var(--space-4); align-items:baseline; font-variant-numeric:tabular-nums }
.k-pack-info > :first-child { margin-inline-end:auto }
.k-pack-note { color:var(--muted); font-family:var(--font-body); font-size:.8125rem; line-height:1.55 }
.k-pack-problem { color:var(--danger) }
"#
