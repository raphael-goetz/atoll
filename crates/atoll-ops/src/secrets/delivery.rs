//! Privileged read with an atomic audit of the versions released to this host.

use std::collections::BTreeMap;

use atoll_control::{SecretRequest, SecretValue, ServiceSecrets, missing_secret};
use atoll_store::{ReadTransaction, Storage};
use atoll_types::{ApiError, ErrorCode};
use serde_json::json;

use super::{Key, SECRETS, denied, open, unavailable};
use crate::{
    Context, Operation, PrincipalKind, ReadOperation, Risk, WriteServices,
    control::{NODE_ASSIGNMENTS, NODE_SECRETS, boundary},
};

pub(crate) struct Bootstrap;

impl Operation for Bootstrap {
    type Input = SecretRequest;
    type Output = ServiceSecrets;
    const NAME: &'static str = NODE_SECRETS;
    const SUMMARY: &'static str =
        "Deliver a preparing server's private startup credentials to its enrolled node";
    const DESCRIPTION: &'static str = "Node only. Resolves the template's names for this exact placement. Send the response only through the server's private startup pipe.";
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Bootstrap {
    async fn execute(
        &self,
        ctx: &Context,
        input: SecretRequest,
    ) -> Result<ServiceSecrets, ApiError> {
        if ctx.principal.kind() != PrincipalKind::Node || ctx.agent_surface().is_some() {
            return Err(denied());
        }
        let scope = boundary(ctx)?;
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let services = ctx.service::<WriteServices>()?;
            // A concurrent stop, rotation or credential revocation is ordered
            // against this whole read. Never use the mutation receipt path.
            services
                .store
                .write(|tx| {
                    ctx.check_deadline()?;
                    ctx.principal.authorize(Self::CAPABILITY, Some(tx))?;
                    let grant = input.grant(tx, scope)?;
                    let mut values = ServiceSecrets::new();
                    let mut versions = BTreeMap::new();
                    for name in grant.names {
                        let key = Key::new(
                            Some(input.network_id),
                            &grant.environment,
                            &grant.service,
                            &name,
                        )?;
                        let stored = tx
                            .get(SECRETS, &key)?
                            .filter(|row| row.value.sealed.is_some())
                            .ok_or_else(|| {
                                let mut error = ApiError::new(
                                    ErrorCode::NotFound,
                                    missing_secret(&name, &grant.template),
                                );
                                error.details = json!({"secret":name,"template":grant.template});
                                error
                            })?
                            .value;
                        let value = SecretValue::new(open(&services.store, &key, &stored)?);
                        versions.insert(name.clone(), stored.version);
                        values.insert(name, value);
                    }
                    input.record_versions(tx, versions)?;
                    let target = format!("instance:{}:{}", input.instance_id, input.generation);
                    let row = WriteServices::access_row(
                        &ctx,
                        Self::NAME,
                        Self::RISK,
                        Some(target),
                        None,
                        None,
                    );
                    services.audit.access(tx, row)?;
                    ctx.check_deadline()?;
                    Ok(values)
                })
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| unavailable())?
    }
}
