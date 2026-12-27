r#"
.studio-freshness > div { margin-inline-start:auto }
.studio-metrics { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr)); gap:var(--ui-gap) }
.studio-insights .insights-filters { align-items:end }
.insights-filters .ui-segments { align-self:end }
.insights-filters .ui-field { flex:1 1 14rem; max-inline-size:24rem }
.insights-panels { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,25rem),1fr)); gap:var(--ui-gap) }
.insights-values { margin:0 }
.insights-values > div { display:flex; flex-wrap:wrap; align-items:baseline; gap:var(--space-2);
  padding-block:var(--space-2); border-block-end:var(--stroke-hairline) solid var(--border) }
.insights-values dd { margin:0; margin-inline-start:auto; font:var(--type-subhead);
  letter-spacing:var(--tracking-subhead); font-variant-numeric:tabular-nums }
.studio-topics { margin:0; padding-inline-start:var(--space-5) }
.studio-events { max-block-size:32rem; overflow:auto; position:relative; padding:var(--space-1) }
@media (width < 768px) {
  .studio-freshness > div { margin-inline-start:0 }
}
"#
