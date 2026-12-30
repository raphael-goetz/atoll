//! Kraken compiles these presentations at its live boundary. The proxy
//! serves its own MOTD and server list. Neither they nor the viewer templates
//! leave a startup-only value in a managed game server.

use atoll_kraken::builtin::{MOTD, SERVER_LIST, SIDEBAR, TAB_LIST, VERSION};

pub(super) fn live(schema: &str, version: u32) -> bool {
    version == VERSION && matches!(schema, MOTD | SERVER_LIST | SIDEBAR | TAB_LIST)
}

#[cfg(test)]
mod tests {
    use atoll_kraken::{
        DraftEdit, Kraken, ReleaseManifest,
        builtin::{BindingCatalog, KIT, NETWORK_SETTINGS},
    };
    use atoll_store::Store;
    use atoll_types::{AccountId, NetworkId};
    use serde_json::json;

    use super::*;

    #[test]
    fn a_status_edit_and_new_viewer_templates_can_roll_forward_and_back_together() {
        let dir = tempfile::tempdir().unwrap();
        let cms = Kraken::new(Store::open(dir.path()).unwrap(), NetworkId::generate());
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let publish = |pins: &[DraftEdit]| -> ReleaseManifest {
            let author = AccountId::generate();
            let draft = cms.create_draft("dev", "Notices", author).unwrap();
            let draft = cms.save_draft(draft.id, draft.edit_version, pins).unwrap();
            let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
            cms.publish(draft.id, candidate.digest, author).unwrap()
        };
        let locales = json!({"network_default":"en","required":[]});
        let text = |line: &str| json!({"translations":{},"packaged":line});
        let lines = |line| json!([text(line), text("Welcome")]);
        let motd = |line| json!({"locales":locales,"refresh_ticks":20,"lines":lines(line)});
        let status = cms
            .create("hub:notice".parse().unwrap(), MOTD, VERSION, motd("Harbor"))
            .unwrap();
        let old = publish(&[DraftEdit::Pin(status.reference())]);
        let changed = cms
            .update(status.id, status.revision, VERSION, motd("Pier"))
            .unwrap();
        let mut edits = vec![DraftEdit::Pin(changed.reference())];
        for (schema, payload) in [
            (
                SERVER_LIST,
                json!({"locales":locales,"refresh_ticks":20,
                "normal":{"lines":lines("Pier"),"version":text("Open")}}),
            ),
            (
                SIDEBAR,
                json!({"locales":locales,"refresh_ticks":20,
                "title":text("Pier"),"lines":[{"text":text("Welcome")}]}),
            ),
            (
                TAB_LIST,
                json!({"locales":locales,"refresh_ticks":20,
                "header":text("Pier"),"footer":text("Welcome"),
                "name_format":text("<player>"),"sorting_groups":[]}),
            ),
        ] {
            let key = format!("hub:{}", schema.trim_start_matches("atoll."))
                .parse()
                .unwrap();
            let row = cms.create(key, schema, VERSION, payload).unwrap();
            edits.push(DraftEdit::Pin(row.reference()));
        }
        let next = publish(&edits);
        assert!(
            super::super::incompatible(&cms, &old, &next, &Default::default())
                .unwrap()
                .is_none()
        );
        assert!(
            super::super::incompatible(&cms, &next, &old, &Default::default())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_allowlist_does_not_cover_unknown_versions_or_gameplay() {
        assert!(!live(MOTD, VERSION + 1));
        assert!(!live(KIT, VERSION));
        assert!(!live(NETWORK_SETTINGS, VERSION));
    }
}
