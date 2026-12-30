use std::collections::BTreeSet;

use atoll_kraken::{
    ReleaseManifest,
    builtin::BindingCatalog,
    client::Compiler,
    distribution::{ConsumerKind, Grant},
    library_file,
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ApiError, ContentId, ErrorCode};

/// Additional content selected by a pinned template, independent of the node request.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ContentRequests {
    types: BTreeSet<String>,
    required_entry: Option<ContentId>,
    schema: Option<String>,
}

impl ContentRequests {
    /// Keep unrelated settings and parser details out of diagnostics.
    pub fn load(store: &Store, configuration: BlobId) -> Result<Self, ApiError> {
        #[derive(serde::Deserialize)]
        struct Template {
            #[serde(default)]
            content: ContentRequests,
        }
        let bytes = store
            .blobs()
            .clone()
            .with_verify_on_read(true)
            .with_max_bytes(1024 * 1024)
            .get(configuration)
            .map_err(atoll_store::Error::from)?;
        let invalid = || {
            ApiError::new(
                ErrorCode::InvalidInput,
                "Check the content settings in the server template",
            )
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        let mut request = toml::from_str::<Template>(text)
            .map_err(|_| invalid())?
            .content;
        if request.required_entry.is_some() != request.schema.is_some() {
            return Err(invalid());
        }
        request.types.extend(request.schema.iter().cloned());
        Ok(request)
    }

    /// Does this template explicitly require the family?
    pub fn includes(&self, family: &str) -> bool {
        self.types.contains(family)
    }

    /// Validate the template requirements alongside the native server readers.
    pub fn compiler(&self) -> Result<Compiler, ApiError> {
        let mut compiler = Compiler::server(&BindingCatalog::default())?;
        for schema in &self.types {
            compiler.require_type(schema)?;
        }
        if let Some((id, schema)) = self.required_entry.zip(self.schema.as_deref()) {
            compiler.require_entry(id, schema)?;
        }
        Ok(compiler)
    }

    /// Grant only the server's definitions and their exact dependencies.
    pub fn grant(&self, compiler: &Compiler, consumer: &str, release: &ReleaseManifest) -> Grant {
        let mut grant = Grant::new(consumer, ConsumerKind::Server, &release.environment);
        for schema in compiler
            .schemas()
            .chain(self.types.iter().map(String::as_str))
        {
            grant = grant.allow_graph(schema);
        }
        // The files of the asset library reach servers and players in the pack.
        for name in release.artifacts.keys() {
            if library_file(name).is_none() {
                grant = grant.allow_artifact(name);
            }
        }
        if release.compatibility.allocation.is_some() {
            grant = grant.allow_allocation();
        }
        for capability in &release.compatibility.required_capabilities {
            grant = grant.capability(capability);
        }
        grant
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_content_never_falls_back_to_an_empty_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for bytes in [
            "[server]\n[content]\nschema = 'test.steps'",
            "[server]\n[content]\ntypes = 'test.steps'",
            "[server]\n[content]\ntypes = ['test.steps'",
        ] {
            let config = store.blobs().put(bytes.as_bytes()).unwrap();
            let error = ContentRequests::load(&store, config).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(!error.message.contains("test.steps"));
        }
    }
}
