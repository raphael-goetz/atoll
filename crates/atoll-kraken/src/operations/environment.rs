use super::*;
use crate::{Environment, ReviewPolicy};
use atoll_types::{Cursor, Page};

/// List the environments of this network with their review policies.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListEnvironments {
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

impl Query for ListEnvironments {
    type Output = Page<Environment>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let all = release::environments(tx, cms.network)?;
        let key = json!((cms.network, &all));
        search::page(all.into_values(), self.limit, self.cursor.as_ref(), key)
    }
}

/// Most approvals a policy may ask for.
const MAX_APPROVALS: u16 = 16;

/// Set the review policy of one environment. Outstanding candidates have to be
/// submitted again under the new policy.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigureEnvironment {
    environment: String,
    /// `settings_version` from `kraken.environment.get`.
    expected_version: u64,
    /// Number of distinct approvals before publication. Zero allows a person
    /// to publish alone.
    required_approvals: u16,
    /// Refuse approvals by the author of the change.
    exclude_author: bool,
}

impl Change for ConfigureEnvironment {
    type Output = Environment;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Environment>> {
        actor.require_staff()?;
        if self.required_approvals > MAX_APPROVALS {
            return Err(invalid("require at most 16 approvals"));
        }
        let n = cms.network;
        let before = release::environment(tx, n, &self.environment)?;
        if before.settings_version != self.expected_version {
            return Err(release::conflict(
                "the environment settings changed, read them again",
            ));
        }
        crate::distribution::check_settings(tx, n, &self.environment)?;
        let mut settings = before.settings.clone();
        settings.review = ReviewPolicy {
            required_approvals: self.required_approvals,
            exclude_author: self.exclude_author,
        };
        let old = before.settings.review;
        let relaxed = settings.review.required_approvals < old.required_approvals
            || (old.exclude_author && !settings.review.exclude_author);
        let mut impact = impact(
            &before.name,
            json!({"environment": before.name, "before": old, "after": settings.review}),
        );
        impact.recovery = vec!["Set the previous review policy again.".into()];
        impact
            .warnings
            .push("Submitted drafts must be submitted again under the new policy.".into());
        // Fewer checks are a decision for a second look in every environment.
        if before.protected() || relaxed {
            impact.approvals.push("ops.production".into());
        }
        let resource = history::Resource::Settings(before.name.clone());
        let expected = self.expected_version;
        Ok(Prepared::new(json!(before), impact, move |tx| {
            Ok(release::configure(
                tx,
                n,
                &before.name,
                expected,
                settings.clone(),
            )?)
        })
        .tracking(resource))
    }
}
