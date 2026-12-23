//! Discord links and AI moderation assist annotations.
//!
//! A Discord link is the subject's own data: export shows it, erasure
//! removes it and open codes, and retention purges expired codes. Model
//! annotations are derived from a case about the subject: export shows the
//! assessments without staff identities, erasure removes them, and
//! retention removes those older than `policy.annotations` or whose case
//! is gone.

use atoll_ops::{assist, discord};
use serde_json::{Value, json};

use super::Source;

pub(super) fn discord() -> Source {
    Source {
        name: "discord",
        tables: discord::TABLES,
        discover: |tx, who| discord::discover(tx, who.subject.network, who.reference),
        export: |tx, who, _| {
            Ok(discord::link(tx, who.subject.network, who.reference)?.map(|link| json!(link)))
        },
        redact: |_, link| Ok(link),
        erase: |tx, who, _, _| {
            discord::erase(tx, who.subject.network, who.reference)?;
            Ok(())
        },
        preview: |tx, limits| discord::expired_codes(tx, limits.now),
        retain: |tx, limits| discord::purge_expired(tx, limits.now),
    }
}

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
    fn discord_links_and_annotations_are_exported_and_erased() {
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
                let issued = discord::issue(tx, network, reference, now)?;
                discord::redeem(
                    tx,
                    network,
                    &issued.code,
                    reference,
                    "123456789012345678",
                    now,
                )?;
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
        let (discord, annotations) = (discord(), annotations());
        let exported = store
            .read(|tx| {
                let limits = Retention::load(tx, now)?;
                assert!((discord.discover)(tx, who)?);
                assert!((annotations.discover)(tx, who)?);
                let link = (discord.export)(tx, who, &limits)?.unwrap();
                let rows = (annotations.export)(tx, who, &limits)?.unwrap();
                Ok((link, (annotations.redact)(who, rows)?))
            })
            .unwrap();
        assert_eq!(exported.0["discord_user"], "123456789012345678");
        assert_eq!(exported.1.as_array().unwrap().len(), 2);
        assert_eq!(exported.1[0]["summary"], "Repeated adverts.");
        assert!(!exported.1.to_string().contains("staff-marker"));

        store
            .write(|tx| {
                let limits = Retention::load(tx, now)?;
                (annotations.erase)(tx, who, &limits, JobId::generate())?;
                (discord.erase)(tx, who, &limits, JobId::generate())?;
                Ok(())
            })
            .unwrap();
        store
            .read(|tx| {
                assert!(!(discord.discover)(tx, who)?);
                assert!(!(annotations.discover)(tx, who)?);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn retention_purges_expired_codes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let then = Timestamp::now();
        store
            .write(|tx| {
                discord::issue(tx, network, PlayerRef::generate(), then)?;
                Ok(())
            })
            .unwrap();
        let later = then.checked_add(discord::CODE_LIFETIME).unwrap();
        let source = discord();
        let pending = store
            .read(|tx| {
                let limits = Retention::load(tx, later)?;
                Ok((source.preview)(tx, &limits)?)
            })
            .unwrap();
        assert_eq!(pending, 1);
        let swept = store
            .write(|tx| {
                let limits = Retention::load(tx, later)?;
                Ok((source.retain)(tx, &limits)?)
            })
            .unwrap();
        assert_eq!(swept, 1);
    }
}
