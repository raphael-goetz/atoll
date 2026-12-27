//! Studio-specific layout appended to the shared token projection by xtask.

// Each included Rust expression is the CSS string literal for one area.
// Keep the assembled sheet a compile-time constant for the asset builder.
pub(super) const STUDIO_CSS: &str = concat!(
    r#"
.studio-entry { min-block-size:100dvh; display:grid; grid-template-columns:minmax(0,1fr);
  place-content:center; justify-items:center; padding:var(--space-6) var(--space-4) }
.studio-form { inline-size:min(100%,30rem); gap:var(--space-6) }
.studio-setup { display:grid; gap:var(--space-2) }
.studio-setup code,.studio-instance code { user-select:all }
.studio-keys { display:grid; grid-template-columns:fit-content(45%) minmax(0,1fr); gap:var(--space-3) }
.studio-waiting { display:grid; justify-items:center; text-align:center; gap:var(--space-3); padding-block:var(--space-8) }
"#,
    include!("console/style.rs"),
    include!("staff/style.rs"),
    include!("insights/style.rs"),
    include!("instances/style.rs"),
    include!("games/style.rs"),
    include!("maps/style.rs"),
    include!("kraken/style.rs"),
);
