//! A Git fetch publishes the same expiring handle as an uploaded folder.
//! Its verified origin comes from the fetcher, never an upload field.
use super::*;

pub(crate) struct Fetched {
    _slot: Slot,
    done: Done,
    source: atoll_part::Git,
}

impl Fetched {
    pub(crate) fn stage(
        ctx: &Context,
        source: atoll_part::Git,
        fetch: impl FnOnce() -> Result<Vec<u8>, ApiError>,
    ) -> Result<Self, ApiError> {
        let uploads = Uploads::from_context(ctx);
        let store = store(ctx)?;
        let scope = &ctx.principal.scope;
        let mut slot = uploads.enter(&session_key(&ctx.principal))?;
        check_pending_count(&store, scope, &uploads.limits())?;
        let limit = uploads.reserve(&mut slot, &store, scope, UploadKind::Part, None)?;
        let bytes = fetch()?;
        let size = bytes.len() as u64;
        if size > limit {
            return Err(quota_used(uploads.limits().asset_quota));
        }
        let blob = upload_blobs(&store)?
            .put(&bytes)
            .map_err(|_| unavailable())?;
        Ok(Self {
            _slot: slot,
            source,
            done: Done { blob, size },
        })
    }

    pub(crate) fn publish(
        &self,
        ctx: &Context,
        tx: &mut WriteTx,
    ) -> Result<FileUploadId, ApiError> {
        let limits = Uploads::from_context(ctx).limits();
        let kind = UploadKind::Part;
        let scope = ctx.principal.scope.clone();
        let mut count = 0;
        tx.visit(FILES, |_, row| {
            count += usize::from(row.value.scope == scope);
            Ok(())
        })?;
        if count >= limits.pending_per_scope
            || used(tx, &scope, kind)?.saturating_add(self.done.size) > kind.quota(&limits)
        {
            return Err(quota_used(kind.quota(&limits)));
        }
        let created = Timestamp::now();
        let pending = Pending {
            git: Some(self.source.clone()),
            scope,
            kind,
            owner: ctx.principal.id.clone(),
            session: session_key(&ctx.principal),
            created,
            expires: created.checked_add(limits.ttl).ok_or_else(unavailable)?,
            name: None,
            parts: Vec::new(),
            declared: self.done.size,
            received: self.done.size,
            done: Some(self.done.clone()),
        };
        let id = FileUploadId::generate();
        tx.put(FILES, &id, &pending, Some(0))?;
        Ok(id)
    }
}

/// A finished immutable handle can only be installed in its original network
/// and by its uploader. The plan binds its record version through consumption.
pub(crate) fn folder(
    ctx: &Context,
    tx: &impl ReadTransaction,
    upload: FileUploadId,
) -> Result<(u64, Vec<u8>, Option<atoll_part::Git>), ApiError> {
    let row = record(tx, &ctx.principal, upload)?;
    if row.value.kind != UploadKind::Part || row.value.owner != ctx.principal.id {
        return Err(not_found());
    }
    let done = row
        .value
        .done
        .ok_or_else(|| invalid("Finish uploading this folder first"))?;
    let bytes = upload_blobs(&store(ctx)?)?
        .with_max_bytes(atoll_part::BUNDLE_LIMIT)
        .get(done.blob)
        .map_err(|_| unavailable())?;
    if BlobId::digest(&bytes) != done.blob {
        return Err(invalid("The uploaded folder changed. Upload it again"));
    }
    Ok((row.version, bytes, row.value.git))
}
