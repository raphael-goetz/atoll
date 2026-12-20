//! Studio-specific layout appended to the shared token projection by xtask.

pub(super) const STUDIO_CSS: &str = r#"
.studio-entry { min-block-size:100dvh; display:grid; align-content:center; justify-items:center; padding:var(--space-4);
  background:radial-gradient(ellipse at 50% 0%, var(--selected), transparent 62%), var(--canvas) }
.studio-form { inline-size:min(100%, 28rem); padding:var(--space-8); gap:var(--space-6);
  border:1px solid var(--border); background:var(--surface); border-radius:var(--radius-dialog) }
.studio-form header { padding-block-end:var(--space-4); border-block-end:1px solid var(--border) }
.studio-form header strong { font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.studio-form header button, .studio-freshness > div, .studio-missing span { margin-inline-start:auto }
.studio-form form > p:not([role]),.studio-setup p,.studio-waiting,.studio-missing svg { color:var(--muted) }
.studio-form form h1 { margin-block-end:calc(-1 * var(--space-2)) }
.studio-form summary, .studio-overview summary, .studio-console summary { padding-block:var(--space-2); color:var(--accent) }
.studio-setup { display:grid; gap:var(--space-2); padding:var(--space-4); background:var(--canvas); border-radius:var(--radius-panel) }
.studio-setup code { color:var(--text); user-select:all }
.studio-json { white-space:pre-wrap; overflow-wrap:anywhere; background:var(--canvas); padding:var(--space-3);
  border-radius:var(--radius-control); font:var(--type-code); letter-spacing:var(--tracking-code) }
.studio-console { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,24rem),1fr));
  gap:var(--space-4); align-items:start }
.studio-console form > div, .studio-console summary, .studio-console pre { max-inline-size:100% }
.studio-console .studio-json { max-block-size:32rem; overflow:auto }
.studio-metrics > * { grid-column:span 4 }
.studio-overview > :first-child { grid-column:span 7 }
.studio-overview > :last-child { grid-column:span 5 }
.studio-waiting { display:grid; justify-items:center; text-align:center; gap:var(--space-3); padding-block:var(--space-8) }
.studio-topics { margin:0; padding-inline-start:var(--space-5) }
.studio-missing { padding-block-end:var(--space-3); border-block-end:1px solid var(--border) }
.studio-overview .ui-data-scroll th { font-weight:normal }
.studio-overview .ui-data-scroll tr > :last-child { text-align:end; color:var(--muted) }
@media (width < 1200px) {
  .studio-metrics > :last-child,.studio-overview > :is(:first-child,:last-child) { grid-column:1 / -1 }
}
@media (width < 768px) {
  .studio-freshness > div { margin-inline-start:0 }
}
@media (width < 480px) {
  .studio-form { padding:var(--space-4); gap:var(--space-4) }
  .ui .studio-form header { gap:var(--space-1) }
}
.studio-groups-pager { padding-block:var(--space-2) }
.studio-groups-pager > span { margin-inline-end:auto }
.studio-groups .ui-data-scroll :is(th,td) { padding-block:var(--space-2) }
.studio-groups .ui-data-scroll tr > :nth-child(2) { text-align:end }
.studio-groups th > span { display:block }
.studio-groups th details { display:none }
.studio-groups th summary { color:var(--accent); margin-block-start:var(--space-1) }
@media (width < 768px) {
  .studio-group-phases { display:none }
  .studio-groups th details { display:block }
  .studio-groups .ui-data-scroll :is(th,td) { padding-inline:var(--space-1) }
}
"#;
