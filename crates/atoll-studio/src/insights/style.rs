r#"
.studio-insights { gap:var(--space-8) }
.studio-insights .insights-filters { align-items:center }
.insights-filters .ui-menu-trigger { inline-size:2.5rem; justify-content:center; padding-inline:0 }
.insights-filters .ui-menu-trigger .ui-btn-text { position:absolute; inline-size:1px; block-size:1px; clip-path:inset(50%); overflow:hidden }
.insights-filters .ui-menu-trigger > svg:last-child { display:none }
.studio-insights .ui-chart { border:0; background:transparent; padding:0 }
.studio-insights .ui-chart-head .ui-data-caption,
.studio-insights .ui-plot-guide,
.studio-insights .ui-legend-item:only-child svg,
.studio-insights [data-solo-line=true] .ui-plot:not(:hover,:focus-within) .ui-plot-dot { display:none }
.studio-insights .ui-legend-item:only-child { color:var(--muted); font:var(--type-caption) }
.trends-wait { display:grid; gap:var(--space-2); margin-block:var(--space-2) }
.studio-insights :is(.ui-chart-data summary,.ui-sample-axis,.ui-data-caption,.ui-caption) {
  font:var(--type-caption); text-transform:none; letter-spacing:normal
}
.studio-insights .ui-chart-data summary { display:list-item; padding-block:var(--space-2) }
.trends-section,.trends-waits,.trends-measure {
  display:grid; grid-template-columns:minmax(0,1fr); align-content:start;
  margin:0; min-inline-size:0; gap:var(--space-3)
}
.trends-columns {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,25rem),1fr));
  gap:var(--space-6) var(--space-8); align-items:start
}
.trends-columns h3 { font:var(--type-body); font-weight:700; letter-spacing:normal }
.trends-columns p { margin-block-start:var(--space-2) }
.trends-measure { gap:var(--space-1); container:trends-measure / inline-size }
.trends-bar {
  display:grid; grid-template-columns:8rem minmax(0,1fr) 7rem; align-items:center;
  gap:var(--space-2); font-variant-numeric:tabular-nums
}
.trends-bar > span { overflow-wrap:anywhere }
.trends-bar strong { text-align:end; overflow-wrap:anywhere }
.trends-track { background:var(--raised); block-size:0.75rem }
.trends-track span { display:block; block-size:100%; background:var(--series-1) }
.trends-values { margin:0; font-variant-numeric:tabular-nums }
.trends-values > div {
  display:flex; flex-wrap:wrap; gap:var(--space-2); padding-block:var(--space-2);
  border-block-end:var(--stroke-hairline) solid var(--border)
}
.trends-values dd { margin:0; margin-inline-start:auto; font-weight:700 }
@container trends-measure (width < 22rem) {
  .trends-bar { grid-template-columns:repeat(2,minmax(0,1fr)) }
  .trends-track { grid-column:1/-1; grid-row:2; margin-block-end:var(--space-2) }
}
@media (forced-colors:active) {
  .trends-track span { background:CanvasText; forced-color-adjust:none }
}

.studio-metrics { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr)); gap:var(--ui-gap) }
.studio-home { min-inline-size:0; overflow-wrap:anywhere }
.home-sections { display:grid; grid-template-columns:minmax(0,1fr); gap:clamp(1.75rem,4vw,2.5rem) }
.home-sections h2 { margin:0 0 var(--space-3); font:400 1.75rem/1 var(--font-display); letter-spacing:normal }
.home-figures { display:flex; flex-wrap:wrap; gap:var(--space-4) clamp(2rem,5vw,4rem); align-items:start }
.home-figures .ui-figure { margin:0 }
.home-figures > * { min-inline-size:0; display:grid; gap:var(--space-1); justify-items:start }
.home-figures .ui-spark svg { background:transparent }
.home-figures .ui-page-link:hover { text-decoration:none }
.home-figures .ui-page-link:is(:hover,:focus-visible) figcaption { color:var(--text); text-decoration:underline }
.home-sections .ui-row-text,.home-sections .ui-page-actions { min-inline-size:0; max-inline-size:100% }
.home-needs .ui-page-row > svg { color:var(--warning); flex:none }
.home-needs .ui-row-text { display:flex; align-items:baseline; gap:var(--space-3) }
.home-needs .ui-row-text > strong { min-inline-size:0 }
.home-needs .ui-row-text time { white-space:nowrap }
.home-needs .home-excerpt,.home-needs .home-reason { min-inline-size:0; max-inline-size:100%; overflow:hidden; white-space:nowrap; text-overflow:ellipsis }
@media (width < 1100px) {
  .home-needs .ui-row-text { flex-wrap:wrap; gap:var(--space-1) var(--space-2) }
  .home-needs .home-reason { white-space:normal }
}
.home-places {
  display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,13rem),1fr));
  gap:var(--space-4)
}
.home-place { min-inline-size:0 }
.home-place .ui-thing { --pad:var(--space-3); block-size:100%; gap:var(--space-1) }
.home-place .ui-thing h3 { font-size:1.5rem; max-inline-size:100% }
.home-picture { position:relative; inline-size:100%; block-size:100%; overflow:hidden }
.home-picture > :is(svg,canvas) {
  position:absolute; inset:0; inline-size:100%; block-size:100%; object-fit:cover; image-rendering:pixelated
}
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
