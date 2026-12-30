r#"
html[data-text-size=large] { font-size:112.5% }
html[data-text-size=largest] { font-size:125% }
html[data-motion=reduce] .ui *,html[data-motion=reduce] .ui *::before,html[data-motion=reduce] .ui *::after {
  transition-duration:0s !important; scroll-behavior:auto !important; animation-duration:.01ms !important; animation-iteration-count:1 !important }
.studio-settings { container:settings / inline-size; min-inline-size:0; overflow-wrap:anywhere }
.settings-body { inline-size:min(100%,46rem) }
.settings-index .ui-page-row { position:relative; padding-block:var(--space-4) }
.settings-index .ui-page-link::after { content:""; position:absolute; inset:0 }
.settings-index .ui-page-row:hover { background:var(--canvas-band) }
.settings-index .ui-page-detail { margin-block-start:.25rem; min-block-size:1lh }
.settings-body,.settings-block,.settings-person,.settings-fields,.studio-tern-settings { min-inline-size:0; align-items:stretch }
.ui .settings-body { gap:var(--space-5) }
.settings-body h2,.settings-body h3,.settings-fields legend { font:400 1.75rem/1.1 var(--font-display) }
.settings-body h2 { margin-block-end:var(--space-2) }
.settings-block,.settings-person,.settings-preference { border-block-start:1px solid var(--border); padding-block-start:var(--space-5) }
.settings-block { margin-block-start:var(--space-4) }
.settings-person { padding-block-start:var(--space-3); gap:var(--space-2) }
.settings-heading { justify-content:space-between }
.settings-facts { margin:0; display:grid; grid-template-columns:max-content minmax(0,1fr); gap:var(--space-3) var(--space-5) }
.settings-facts dt { color:var(--muted) }
.settings-facts dd { margin:0 }
@container settings (width < 27rem) {
  .settings-facts { grid-template-columns:minmax(0,1fr); gap:var(--space-1) }
  .settings-facts dd { margin-block-end:var(--space-3) }
}
.settings-counts { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,9rem),1fr)); gap:var(--space-3) }
.settings-fields { border:0; padding:0; margin:0 }
.settings-fields legend { padding:0; padding-block-end:var(--space-4) }
.settings-body :where(.ui-stack,.ui-page-details) > .ui-btn { align-self:start; justify-self:start; max-inline-size:100% }
.settings-body .ui-page-details[open] > :is(p,div,button,pre) { margin-block-start:.75rem }
.invite-roles { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)); gap:var(--space-3) }
.settings-steps { margin:0; padding-inline-start:1.5rem; display:grid; gap:var(--space-5) }
.settings-steps li > * + * { margin-block-start:var(--space-3) }
.join-entry { margin:0; display:grid; grid-template-columns:4rem minmax(0,1fr) auto; gap:var(--space-3);
  max-inline-size:36rem; padding:var(--space-3); background:var(--chat-black); color:var(--chat-gray);
  font:400 1.375rem/1.2 var(--font-display) }
.join-entry-picture { inline-size:4rem; block-size:4rem }
.join-entry-picture canvas { display:block; inline-size:100%; block-size:100%; image-rendering:pixelated }
.join-entry-picture[data-empty=true] { border:2px dashed var(--chat-dark-gray) }
.join-entry-lines { min-inline-size:0 }
.join-entry-lines div { white-space:pre-wrap; min-block-size:1.2em }
.settings-credential { user-select:all; overflow-wrap:anywhere }
.settings-body :is(pre,code) { white-space:pre-wrap; overflow-wrap:anywhere }
.settings-body :is(.ui-theme-picker,.ui-segmented) { flex-wrap:wrap; max-inline-size:100% }
.retention-table { table-layout:fixed; border-collapse:collapse; inline-size:100%; text-align:start }
.retention-table th { font-weight:400; text-align:start; padding-inline-end:var(--space-3) }
.retention-table thead th { color:var(--muted); font-size:.8125rem; padding-block:var(--space-2) }
.retention-table tr { border-block-end:1px solid var(--border) }
.retention-table td { padding-block:.5rem }
.retention-table td .ui-field { max-inline-size:14rem }
.retention-help { display:none }
.retention-table tr:focus-within .retention-help { display:block; margin-block-start:var(--space-1) }
.retention-table td .ui-field label { position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%) }
"#
