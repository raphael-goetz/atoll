//! AI moderation assist annotations.
//!
//! Model annotations are derived from a case about the subject: export shows
//! the assessments without staff identities, erasure removes them, and
//! retention removes those older than `policy.annotations` or whose case
//! is gone.

use atoll_ops::assist;
use serde_json::Value;

use super::Source;

pub(super) fn annotations() -> Source {
    Source {
        name: "assist_annotations",
        tables: assist::TABLES,
        discover: |tx, who| assist::discover(tx, who.subject.network, who.reference),
        export: |tx, who, _| {
            let rows = assist::export(tx, who.subject.network, who.reference)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            super::handlers::project_rows(
                rows,
                &[
                    "advisory",
                    "at",
                    "model",
                    "score",
                    "labels",
                    "summary",
                    "uncertainty",
                    "accepted",
                ],
            )
        },
        erase: |tx, who, _, _| {
            assist::erase(tx, who.subject.network, who.reference)?;
            Ok(())
        },
        preview: |tx, limits| assist::expired(tx, limits.cutoff(limits.policy.annotations)?),
        retain: |tx, limits| assist::retain(tx, limits.cutoff(limits.policy.annotations)?),
    }
}

#[cfg(test)]
mod tests {
    use atoll_ai::triage::{Assessment, Label, Uncertainty};
    use atoll_moderation::cases::{self, Filing, Reporter};
    use atoll_ops::{assist::Annotation, jobs::JobId};
    use atoll_store::{Storage, Store};
    use atoll_types::{CaseId, NetworkId, Timestamp, players::PlayerRef};

    use super::*;
    use crate::{
        players::Subject,
        privacy::{Retention, Target},
    };

    fn annotation(summary: &str) -> Annotation {
        Annotation {
            number: 0,
            advisory: true,
            assessment: Assessment {
                score: 40,
                labels: vec![Label::Spam],
                summary: summary.into(),
                uncertainty: Uncertainty::Medium,
                sources: vec![0],
            },
            sources: vec![],
            provider: atoll_ai::ProviderKind::Local,
            model: "fake-local".into(),
            case_revision: 1,
            requested_by: "acct_staff-marker".into(),
            at: Timestamp::now(),
            review: None,
        }
    }

    #[test]
    fn annotations_are_exported_and_erased() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let reference = PlayerRef::generate();
        let who = Target {
            subject: Subject {
                network,
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            },
            reference,
            account: None,
        };
        let now = Timestamp::now();
        store
            .write(|tx| {
                let filed = cases::report(
                    tx,
                    network,
                    Filing {
                        statement: CaseId::generate(),
                        reporter: Reporter::Player(PlayerRef::generate()),
                        subject: reference,
                        reason: "spam".into(),
                        evidence: vec![],
                        at: now,
                    },
                )?;
                assist::append(tx, network, filed.case_id, annotation("Repeated adverts."))?;
                assist::append(tx, network, filed.case_id, annotation("Second run."))?;
                Ok(())
            })
            .unwrap();
        let annotations = annotations();
        let exported = store
            .read(|tx| {
                let limits = Retention::load(tx, now)?;
                assert!((annotations.discover)(tx, who)?);
                let rows = (annotations.export)(tx, who, &limits)?.unwrap();
                Ok((annotations.redact)(who, rows)?)
            })
            .unwrap();
        assert_eq!(exported.as_array().unwrap().len(), 2);
        assert_eq!(exported[0]["summary"], "Repeated adverts.");
        assert!(!exported.to_string().contains("staff-marker"));

        store
            .write(|tx| {
                let limits = Retention::load(tx, now)?;
                (annotations.erase)(tx, who, &limits, JobId::generate())?;
                Ok(())
            })
            .unwrap();
        store
            .read(|tx| {
                assert!(!(annotations.discover)(tx, who)?);
                Ok(())
            })
            .unwrap();
    }
}
