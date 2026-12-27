r#"
.studio-groups-pager { padding-block:var(--space-2) }
.studio-groups-pager > span { margin-inline-end:auto }
.studio-groups { container:studio-groups / inline-size }
.studio-topology { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-4); align-items:start }
@container studio-groups (width >= 67rem) {
  .studio-topology { grid-template-columns:minmax(0,1fr) 20rem }
}
.studio-groups > .ui-data-scroll :is(th,td) { padding-block:var(--space-2) }
.studio-groups > .ui-data-scroll th > span { display:block }
.studio-groups > .ui-data-scroll th > details { display:none }
.studio-instance { display:grid; gap:var(--space-1); padding-block:var(--space-1) }
.studio-groups > .ui-row { column-gap:var(--space-5) }
@container studio-groups (width < 44rem) {
  .studio-group-phases { display:none }
  .studio-groups > .ui-data-scroll th > details { display:block }
  .studio-groups > .ui-data-scroll :is(th,td) { padding-inline:var(--space-1) }
}
"#
