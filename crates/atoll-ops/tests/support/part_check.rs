// Exercise the embedded Kraken API with a host that checks the part
// layer and carries the preceding release's bindings through ordinary edits.
pub(super) fn with_part_check(cms: atoll_kraken::Kraken, store: Store) -> atoll_kraken::Kraken {
    let source = cms.clone();
    cms.with_release_check(move |proposal| {
        let mut files = std::collections::BTreeMap::new();
        if let Some(parent) = proposal.parent {
            for (artifact, pin) in source.release(parent)?.artifacts {
                if let Some(path) = artifact.strip_prefix("file:part/") {
                    files.insert(format!("part/{path}"), pin);
                }
            }
        }
        if let Some(change) = proposal.part_files {
            change.overlay(&mut files)?;
        }
        atoll_pack::parts::overlay(
            store.blobs(),
            atoll_pack::compiler::Target::Java26_4_1,
            &files,
        )?;
        Ok(Some(files))
    })
}
