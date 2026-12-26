//! AI moderation assist annotations.
//!
//! Model annotations are derived from a case about the subject: export shows them
//! without staff identities and without the summary, which retells reports of
//! other people. An annotation made from preserved chat shows only that it
//! exists, because the export needs no evidence duty. Erasure removes them,
//! those of cases redacted for a reporter too (see `cases`), and retention
//! removes those older than `policy.annotations` or whose case is gone.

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
                    "evidence",
                    "score",
                    "labels",
                    "uncertainty",
                    "accepted",
                ],
            )
        },
        erase: |tx, who, limits, _| {
            if limits.account_only() {
                return Ok(());
            }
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
    use atoll_moderation::cases::{self, Edit, Filing, Reporter, Resolution};
    use atoll_ops::{assist::Annotation, jobs::JobId};
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, CaseId, NetworkId, Timestamp, players::PlayerRef};

    use serde_json::json;

    use super::*;
    use crate::{
        players::Subject,
        privacy::{Retention, Target},
    };

    fn annotation(summary: &str) -> Annotation {
        Annotation {
            number: 0,
            advisory: true,
            evidence: false,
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
                let mut chat = annotation("Second run.");
                chat.evidence = true;
                assist::append(tx, network, filed.case_id, chat)?;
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
        assert_eq!(exported[0]["score"], 40);
        assert_eq!(exported[0]["labels"], json!(["spam"]));
        // Made from preserved chat: only that it exists.
        let row = exported[1].as_object().unwrap();
        // Another crate may enable serde_json's preserve_order.
        let mut fields: Vec<_> = row.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["accepted", "advisory", "at", "evidence", "model"]);
        // A summary retells what other people reported.
        let text = exported.to_string();
        for private in ["staff-marker", "Repeated adverts", "Second run"] {
            assert!(!text.contains(private), "{private}: {text}");
        }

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

    #[test]
    fn an_erased_reporter_takes_the_annotations_of_the_redacted_case_along() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let (reporter, staff) = (PlayerRef::generate(), AccountId::generate());
        let who = Target {
            subject: Subject {
                network,
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            },
            reference: reporter,
            account: None,
        };
        let now = Timestamp::now();
        let (redacted, open, other) = store
            .write(|tx| {
                let mut file = |by: PlayerRef| {
                    let filing = Filing {
                        statement: CaseId::generate(),
                        reporter: Reporter::Player(by),
                        subject: PlayerRef::generate(),
                        reason: "He hit me".into(),
                        evidence: vec![],
                        at: now,
                    };
                    let id = cases::report(tx, network, filing)?.case_id;
                    assist::append(tx, network, id, annotation("Somebody was hit."))?;
                    Ok::<_, atoll_types::ApiError>(id)
                };
                let (redacted, open) = (file(reporter)?, file(reporter)?);
                let other = file(PlayerRef::generate())?;
                cases::edit(tx, network, redacted, 1, staff, Edit::Claim, now)?;
                let done = Edit::Resolve(Resolution::NoAction, "Done".into());
                cases::edit(tx, network, redacted, 2, staff, done, now)?;
                Ok((redacted, open, other))
            })
            .unwrap();
        let count = |case| {
            let subject = store
                .read(|tx| Ok(cases::get(tx, network, case)?.subject))
                .unwrap();
            store
                .read(|tx| Ok(assist::export(tx, network, subject)?.len()))
                .unwrap()
        };
        assert_eq!([redacted, open, other].map(count), [1, 1, 1]);
        store
            .write(|tx| {
                let limits = Retention::load(tx, now)?;
                for source in [annotations(), super::super::cases::source()] {
                    (source.erase)(tx, who, &limits, JobId::generate())?;
                }
                Ok(())
            })
            .unwrap();
        // An unresolved case is kept as it is until it is resolved.
        assert_eq!([redacted, open, other].map(count), [0, 1, 1]);
    }
}
