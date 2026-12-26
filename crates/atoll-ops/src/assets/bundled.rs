//! Asset registration inside a scaffold transaction. Validate in the
//! scaffold's temporary store. Apply only inserts still-vacant paths.

use super::*;

struct File {
    bytes: &'static [u8],
    used_as: AssetUse,
    checked: Checked,
}

#[derive(Default)]
pub(crate) struct Files(BTreeMap<String, File>);

impl Files {
    pub(crate) fn prepare(
        scratch: &Store,
        files: &BTreeMap<String, &'static [u8]>,
    ) -> Result<Self, ApiError> {
        let mut ready = Self::default();
        for (path, &bytes) in files {
            let (_, name) = path
                .split_once(':')
                .ok_or_else(|| invalid("Missing asset namespace"))?;
            let (used_as, grid) = if name.starts_with("textures/font/") {
                (
                    AssetUse::Font,
                    Some(GlyphGrid {
                        columns: 1,
                        rows: 1,
                    }),
                )
            } else {
                let kind = match AssetUse::from_name(name) {
                    Some(kind @ (AssetUse::Model | AssetUse::ItemTexture | AssetUse::Sound)) => {
                        kind
                    }
                    _ => return Err(invalid(format!("Unsupported template file {path}"))),
                };
                (kind, None)
            };
            check_path(path, used_as)?;
            let checked = validate(scratch.blobs(), bytes, path, used_as, grid)?;
            ready.0.insert(
                path.clone(),
                File {
                    bytes,
                    used_as,
                    checked,
                },
            );
        }
        Ok(ready)
    }

    pub(crate) fn plan(
        &self,
        ctx: &Context,
        tx: &impl ReadTransaction,
    ) -> Result<BTreeMap<String, Value>, ApiError> {
        let mut plan = BTreeMap::new();
        if self.0.is_empty() {
            return Ok(plan);
        }
        ctx.principal.authorize("content.write", None)?;
        let scope = ctx.principal.scope.as_str();
        let index = tx
            .get(INDEX, scope)?
            .map(|row| row.value)
            .unwrap_or_default();
        let mut added = 0;
        let mut bytes = 0_u64;
        for (path, file) in &self.0 {
            let old = index.paths.get(path).map(|row| row.hash);
            let record = &file.checked.record;
            if old.is_none() {
                added += 1;
                bytes = bytes.saturating_add(record.size);
            }
            plan.insert(
                path.clone(),
                json!({
                    "hash": record.hash, "keep": old, "add": old.is_none(), "bytes": record.size
                }),
            );
        }
        check_room(ctx, &index, added, 0, bytes)?;
        Ok(plan)
    }

    pub(crate) fn save(&self, ctx: &Context, tx: &mut WriteTx) -> Result<(), ApiError> {
        let plan = self.plan(ctx, tx)?;
        if !plan.values().any(|change| change["add"] == true) {
            return Ok(());
        }
        let scope = ctx.principal.scope.as_str();
        let store = store(ctx)?;
        let mut index = tx
            .get(INDEX, scope)?
            .map(|row| row.value)
            .unwrap_or_default();
        for (path, file) in &self.0 {
            if index.paths.contains_key(path) {
                continue;
            }
            let record = &file.checked.record;
            if store.blobs().put(file.bytes).map_err(|_| unavailable())? != record.hash {
                return Err(unavailable());
            }
            let entry = AssetEntry {
                path: path.clone(),
                hash: record.hash,
                kind: record.kind,
                used_as: file.used_as,
                size: record.size,
                metadata: record.metadata.clone(),
                findings: file.checked.findings.clone(),
                textures: Vec::new(),
                file_name: None,
                registered_at: Timestamp::now(),
                registered_by: ctx.principal.id.clone(),
            };
            insert(tx, scope, &mut index, &entry, false)?;
        }
        tx.put(INDEX, scope, &index, None)?;
        Ok(())
    }
}
