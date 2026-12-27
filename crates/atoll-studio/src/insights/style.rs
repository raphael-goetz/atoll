r#"
.studio-insights .insights-filters { align-items:end }
.insights-filters .ui-segments { align-self:end }
.insights-filters .ui-field { flex:1 1 14rem; max-inline-size:24rem }
.insights-panels { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,25rem),1fr)); gap:var(--ui-gap) }
.insights-values { margin:0 }
.insights-values > div { display:flex; flex-wrap:wrap; align-items:baseline; gap:var(--space-2);
  padding-block:var(--space-2); border-block-end:var(--stroke-hairline) solid var(--border) }
.insights-values dd { margin:0; margin-inline-start:auto; font:var(--type-subhead);
  letter-spacing:var(--tracking-subhead); font-variant-numeric:tabular-nums }
.studio-metrics { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr)); gap:var(--ui-gap) }
.studio-home { min-inline-size:0; overflow-wrap:anywhere }
.home-sections { display:grid; grid-template-columns:minmax(0,1fr); gap:clamp(1.75rem,4vw,2.5rem) }
.home-sections h2 { margin:0 0 var(--space-3); font:400 1.75rem/1 var(--font-display); letter-spacing:normal }
.home-figures { display:flex; flex-wrap:wrap; gap:var(--space-4) clamp(2rem,5vw,4rem); align-items:start }
.home-figures .ui-figure { margin:0 }
.home-figures > * { min-inline-size:0 }
.home-sections .ui-row-text,.home-sections .ui-page-actions { min-inline-size:0; max-inline-size:100% }
.home-needs .ui-page-row > svg { color:var(--warning); flex:none }
.home-picture { display:grid; position:relative; flex:none; place-items:center; inline-size:4.5rem; block-size:2.875rem;
  color:var(--muted); background:var(--canvas-band); overflow:hidden }
.home-picture canvas { position:absolute; inset:0; inline-size:100%; block-size:100%; image-rendering:pixelated }
.home-copy:empty { display:none }
.home-copy code { user-select:all }
.home-steps-title,.home-change { display:flex; align-items:center; flex-wrap:wrap; justify-content:space-between; gap:var(--space-2) }
.home-steps-title { margin-block-end:var(--space-3) }
.home-steps-title h2 { margin:0 }
.home-step { color:var(--muted); display:flex }
.home-step[data-done=true] { color:var(--success) }
.home-change { min-block-size:3.25rem; padding-block:var(--space-2); border-block-end:1px solid var(--card-edge) }
.home-change time { color:var(--muted); font:400 .8125rem/1.46 var(--font-body) }
@media (width < 768px) {
  .home-sections .ui-page-row { padding-block:var(--space-3) }
  .home-sections .ui-page-row .ui-page-actions { flex:1 0 100%; justify-content:end }
  .home-needs .ui-row-text { flex-basis:65% }
}
"#
