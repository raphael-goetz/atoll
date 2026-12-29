r#"
.ce-signs {display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,7rem),1fr)); gap:var(--space-2)}
.ce-sign {
    display:grid; grid-template-columns:minmax(0,1fr); align-content:start; text-align:center;
    padding:var(--space-2); gap:var(--space-1); cursor:pointer; font:inherit;
    border:1px solid var(--border); border-radius:var(--radius-2); color:var(--text); background:var(--surface);
    overflow-wrap:anywhere;
}
.ce-sign .k-picture,.ce-sign-space {
    display:grid; place-items:center; aspect-ratio:1; inline-size:100%; overflow:hidden;
    background:repeating-conic-gradient(#101626 0 25%,#20283a 0 50%) 0 0/1rem 1rem; color:#fff;
}
.ce-sign .k-picture .ui-field-help {color:inherit}
.ce-sign[aria-pressed=true],.ce-sign:hover {background:var(--selected); border-color:var(--focus)}
.ce-sign:focus-visible {outline:2px solid var(--focus); outline-offset:2px}
"#
