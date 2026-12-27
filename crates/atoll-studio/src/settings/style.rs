r#"
html[data-text-size=large] { font-size:112.5% }
html[data-text-size=largest] { font-size:125% }
html[data-motion=reduce] .ui *,html[data-motion=reduce] .ui *::before,html[data-motion=reduce] .ui *::after {
  transition-duration:0s !important; scroll-behavior:auto !important; animation-duration:.01ms !important; animation-iteration-count:1 !important }
.studio-settings { container:settings / inline-size; min-inline-size:0; overflow-wrap:anywhere }
.settings-layout { display:grid; grid-template-columns:13.5rem minmax(0,43rem); column-gap:clamp(2rem,5cqi,4.5rem); align-items:start }
.settings-layout > .ui-page-tabs { display:grid; grid-template-columns:minmax(0,1fr); gap:.125rem; border:0 }
.settings-layout > .ui-page-tabs .ui-page-link { display:block; line-height:1.5; padding:.625rem .75rem; border:0; border-inline-start:3px solid transparent }
.settings-layout > .ui-page-tabs [aria-current] { color:var(--text); background:var(--card); border-inline-start-color:var(--series-1) }
.settings-layout > .ui-page-tabs .ui-page-link:hover { background:var(--canvas-band); text-decoration:none }
.settings-body,.settings-block,.settings-person,.settings-fields,.studio-tern-settings { min-inline-size:0; align-items:stretch }
.ui .settings-body { gap:var(--space-5) }
.settings-body h2,.settings-body h3,.settings-fields legend { font:400 1.75rem/1.1 var(--font-display) }
.settings-body h2 { margin-block-end:var(--space-2) }
.settings-block,.settings-person,.settings-preference { border-block-start:1px solid var(--border); padding-block-start:var(--space-5) }
.settings-block { margin-block-start:var(--space-4) }
.settings-person { padding-block-start:var(--space-3); gap:var(--space-2) }
.settings-heading { justify-content:space-between }
.settings-fields { border:0; padding:0; margin:0 }
.settings-fields legend { padding:0; padding-block-end:var(--space-4) }
.settings-body :where(.ui-stack,.ui-page-details) > .ui-btn { align-self:start; justify-self:start; max-inline-size:100% }
.settings-body .ui-page-details[open] > :is(p,div,button,pre) { margin-block-start:.75rem }
.settings-credential { user-select:all; overflow-wrap:anywhere }
.settings-body :is(pre,code) { white-space:pre-wrap; overflow-wrap:anywhere }
.settings-body :is(.ui-theme-picker,.ui-segmented) { flex-wrap:wrap; max-inline-size:100% }
.retention-table { table-layout:fixed; border-collapse:collapse; inline-size:100%; text-align:start }
.retention-table th { font-weight:400; text-align:start; padding-inline-end:var(--space-3) }
.retention-table thead th { color:var(--muted); font-size:.8125rem; padding-block:var(--space-2) }
.retention-table tr { border-block-end:1px solid var(--border) }
.retention-table td { padding-block:.5rem }
.retention-table td .ui-field { max-inline-size:14rem }
.retention-table td .ui-field label { position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%) }
@container settings (width < 51rem) {
  .settings-layout { grid-template-columns:minmax(0,1fr) }
  .settings-layout > .ui-page-tabs { display:flex; flex-wrap:wrap; gap:.25rem .75rem; margin-block-end:var(--space-5) }
  .settings-layout > .ui-page-tabs .ui-page-link { padding:.375rem 0; border:0; border-block-end:3px solid transparent }
  .settings-layout > .ui-page-tabs [aria-current] { border-block-end-color:var(--series-1); background:transparent }
}
"#
