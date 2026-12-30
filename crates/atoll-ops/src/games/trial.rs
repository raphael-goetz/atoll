//! `game.test`: a run in the lab and the report it leaves.

use std::{sync::Arc, time::Duration};

use atoll_kraken::{
    DraftId,
    operations::{Query as _, Submission},
};
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Candidate, Check, Finding, Issue, MAX_REPORTS, Moment, Progress, Pushed, Record, SuiteBy,
    Trial, conflict,
    definition::{Definition, resolve},
    lab,
    operations::{current, drafted, open_draft},
    record, save,
    saved_map::Pin,
};
use crate::{
    Context, Impact, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
    WriteServices,
    jobs::{JobOperation, JobRef, Step},
    kraken::{self, EDIT, READ},
};

const POLL: Duration = Duration::from_secs(1);

/// The five things a report tells apart, weakest first.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The entries are valid and fit together.
    Definition,
    /// The component is the pinned one and belongs to the definition.
    Build,
    /// The component loads and a server starts a round with it.
    Startup,
    /// Bots reach the objective, the failure path fails and a replay agrees.
    Playability,
    /// All of these hold for one candidate that can be submitted.
    Release,
}

/// One level with its result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LevelResult {
    /// Level.
    pub level: Level,
    #[serde(flatten)]
    /// Its result.
    pub check: Check,
}

/// What one test proved, and for what.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    /// Identity of the run.
    pub id: OperationId,
    /// Who wrote the suite. One by the author of the component proves only
    /// what they chose to ask.
    pub suite: SuiteBy,
    /// What was tested. Absent if the definition was not valid.
    pub candidate: Option<Candidate>,
    /// Digest of the candidate. A report is evidence for this digest only.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// Results, weakest level first.
    pub levels: Vec<LevelResult>,
    /// Problems of the definition, by entry and field.
    pub problems: Vec<Issue>,
    /// The limit that ended the run, if one did.
    pub limit: Option<String>,
    /// End of the run.
    pub finished_at: Timestamp,
    #[schemars(with = "String")]
    timeline: BlobId,
}

impl Report {
    /// Whether every level passed.
    pub fn passed(&self) -> bool {
        self.levels.len() == 5 && self.levels.iter().all(|row| row.check.passed)
    }

    /// Whether this report allows the publication of its candidate.
    pub fn releasable(&self) -> bool {
        self.candidate.is_some() && self.limit.is_none() && self.passed()
    }

    /// Whether one level passed.
    pub fn reached(&self, level: Level) -> bool {
        self.levels
            .iter()
            .any(|row| row.level == level && row.check.passed)
    }
}

#[derive(Serialize, Deserialize)]
struct Run {
    #[serde(default)]
    source_map: Option<Pin>,
    id: OperationId,
    suite: SuiteBy,
    candidate: Candidate,
    digest: BlobId,
    /// Draft and edit version that the bots play. `None` for the published
    /// entries.
    #[serde(default)]
    draft: Option<(DraftId, u64)>,
    build: Check,
    /// The [Trial]. A restarted host begins the same run again.
    trial: BlobId,
    percent: u8,
}

fn store(ctx: &Context) -> Result<&atoll_store::Store, ApiError> {
    Ok(&ctx.service::<WriteServices>()?.store)
}

fn put(ctx: &Context, value: &impl Serialize) -> Result<BlobId, ApiError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode a test"))?;
    Ok(store(ctx)?
        .blobs()
        .put(&bytes)
        .map_err(atoll_store::Error::from)?)
}

fn load<T: serde::de::DeserializeOwned>(ctx: &Context, id: BlobId) -> Result<T, ApiError> {
    let bytes = store(ctx)?
        .blobs()
        .get(id)
        .map_err(atoll_store::Error::from)?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Unreadable test"))
}

/// Select what to test.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TestInput {
    /// Key given to `game.scaffold`.
    key: String,
    /// Test the game as this Kraken draft would release it: a restore, or a
    /// change to an entry that the game uses. The game's own draft if absent.
    #[serde(default)]
    draft_id: Option<DraftId>,
}

/// Run of an unfinished job of `game.test`.
pub(super) fn running(operation: &str, checkpoint: &Value) -> Option<OperationId> {
    if operation != Test::NAME {
        return None;
    }
    let run: Option<Run> = serde_json::from_value(checkpoint.clone()).ok()?;
    run.map(|run| run.id)
}

/// Resolve the game as it is saved now.
fn definition(
    ctx: &Context,
    tx: &impl ReadTransaction,
    TestInput { key, draft_id }: &TestInput,
) -> Result<Result<(Definition, bool), Vec<Issue>>, ApiError> {
    let network = super::network(ctx)?;
    let cms = kraken::service(ctx)?;
    let known = record(ctx, tx, network, key)?;
    let rows = match draft_id {
        Some(draft) => drafted(ctx, tx, &cms, key, *draft)?,
        None => current(ctx, tx, &cms, key, &known)?,
    };
    let runtime = lab(ctx)?.runtime();
    let mut state = resolve(tx, store(ctx)?, &cms, &known, key, &rows, runtime)?;
    if let Ok(now) = &mut state {
        if let Some(pin) = &now.source_map {
            pin.authorize(ctx, tx)?;
        }
        if known.template == super::Template::GhostHouse && now.suite == SuiteBy::Template {
            let route = super::template::pinned_house(
                store(ctx)?,
                now.candidate.world,
                &now.guest.settings,
                now.candidate.seed,
            )?;
            let scenario = match route {
                Ok(scenario) => scenario,
                Err(issue) => return Ok(Err(vec![issue])),
            };
            if let Err(issues) = scenario.check(&now.guest.settings) {
                return Ok(Err(issues));
            }
            now.scenario = scenario;
        }
    }
    Ok(state.map(|now| {
        let pinned = match draft_id {
            // A restore may name an earlier build.
            Some(_) => known.knows(now.candidate.component),
            None => now.candidate.component == known.component,
        };
        (now, pinned)
    }))
}

/// The draft that a test is about, with its edit version now.
fn tested(ctx: &Context, input: &TestInput) -> Result<Option<(DraftId, u64)>, ApiError> {
    let network = super::network(ctx)?;
    let known = store(ctx)?.read(|tx| Ok(record(ctx, tx, network, &input.key)?))?;
    drafted_now(ctx, input, &known)
}

fn drafted_now(
    ctx: &Context,
    input: &TestInput,
    known: &Record,
) -> Result<Option<(DraftId, u64)>, ApiError> {
    let cms = kraken::service(ctx)?;
    match input.draft_id.or(open_draft(&cms, Some(known))?) {
        Some(id) => Ok(Some((id, cms.draft(id)?.edit_version))),
        None => Ok(None),
    }
}

/// Whether the entries of a passing game can go into a release. `None` while
/// the pack compiler is busy with another draft.
fn release_check(
    ctx: &Context,
    input: &TestInput,
    draft: Option<(DraftId, u64)>,
    below: bool,
) -> Result<Option<Check>, ApiError> {
    if !below {
        return Ok(Some(Check::fail("an earlier level did not pass")));
    }
    // The bots played the earlier version, and that says nothing about this one.
    if tested(ctx, input)? != draft {
        return Ok(Some(outdated()));
    }
    let Some((id, version)) = draft else {
        return Ok(Some(Check::pass("the published entries are unchanged")));
    };
    let cms = kraken::service(ctx)?;
    let submission = Submission::new(id, version);
    store(ctx)?
        .read(|tx| Ok(verdict(submission.query(tx, &cms, None).map(drop))))
        .map_err(Into::into)
}

fn outdated() -> Check {
    Check::fail("the draft changed after the test began. Test it again")
}

/// A report on its way into the store, with the draft version that it is about.
#[derive(Serialize, Deserialize)]
struct Finished {
    #[serde(default)]
    source_map: Option<Pin>,
    report: Report,
    draft: Option<(DraftId, u64)>,
}

impl Finished {
    /// The report to keep, given the version that is saved at that moment.
    fn settle(self, now: Option<(DraftId, u64)>) -> Report {
        let mut report = self.report;
        if now != self.draft {
            for row in &mut report.levels {
                if row.level == Level::Release && row.check.passed {
                    row.check = outdated();
                }
            }
        }
        report
    }
}

fn verdict(submission: Result<(), ApiError>) -> Option<Check> {
    match submission {
        Ok(()) => Some(Check::pass("the draft can be submitted")),
        Err(error) if error.code == ErrorCode::RateLimited => None,
        Err(error) => Some(Check::fail(format!(
            "the draft cannot be submitted: {error}"
        ))),
    }
}

fn level(level: Level, check: Check) -> LevelResult {
    LevelResult { level, check }
}

struct Test;

impl Operation for Test {
    type Input = TestInput;
    type Output = JobRef;
    const NAME: &'static str = "game.test";
    const SUMMARY: &'static str = "Let bots play a game in a throwaway world and write a report";
    const DESCRIPTION: &'static str = "The run has its own process, world and store, which are deleted at its end. Rewards and results reach nobody. Time, memory, ticks, effects and output are limited, and the report names a limit that ended the run. The report has five levels: definition, build, startup, playability and release.";
    const CAPABILITY: &'static str = EDIT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl JobOperation for Test {
    const RELATED_GRANTS: &'static [&'static str] = &[READ];

    fn preview(
        &self,
        ctx: &Context,
        input: &TestInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let state = definition(ctx, tx, input)?;
        let (observed, changes) = match &state {
            Ok((now, _)) => (
                json!(now.digest),
                json!({
                    "game": input.key,
                    "candidate": now.candidate,
                    "suite": now.suite,
                    "bots": now.scenario.players,
                }),
            ),
            Err(issues) => (
                json!(issues),
                json!({"game": input.key, "problems": issues}),
            ),
        };
        Ok(Preview {
            observed,
            impact: Impact {
                resources: vec![format!("game:{}", input.key)],
                changes,
                affected_players: Some(0),
                warnings: if state.is_err() {
                    vec!["The definition has problems. The test will only report them.".into()]
                } else {
                    Vec::new()
                },
                cost: Some("One server process on this host for a few minutes at most.".into()),
                ..Impact::default()
            },
        })
    }

    fn step(&self, ctx: &Context, input: &TestInput, checkpoint: Value) -> Result<Step, ApiError> {
        let run: Option<Run> = serde_json::from_value(checkpoint)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid test checkpoint"))?;
        let Some(mut run) = run else {
            return begin(ctx, input);
        };
        let lab = lab(ctx)?;
        let finding = match lab.poll(run.id) {
            None => {
                lab.start(run.id, load::<Trial>(ctx, run.trial)?)?;
                return wait(&run);
            }
            Some(Progress::Running(percent)) => {
                let percent = percent.clamp(1, 95);
                if percent > run.percent {
                    run.percent = percent;
                    return Ok(Step::Progress {
                        percent,
                        checkpoint: crate::encode(&run)?,
                    });
                }
                return wait(&run);
            }
            Some(Progress::Done(finding)) => finding.bounded(),
        };
        let Finding {
            startup,
            playability,
            limit,
            timeline,
        } = finding;
        let below = run.build.passed && startup.passed && playability.passed && limit.is_none();
        // The run is over and the lab keeps its result. Ask again until the
        // job's own time is up.
        let Some(release) = release_check(ctx, input, run.draft, below)? else {
            return wait(&run);
        };
        let report = Report {
            id: run.id,
            suite: run.suite,
            candidate: Some(run.candidate),
            digest: run.digest,
            levels: vec![
                level(Level::Definition, Check::pass("every entry is valid")),
                level(Level::Build, run.build),
                level(Level::Startup, startup),
                level(Level::Playability, playability),
                level(Level::Release, release),
            ],
            problems: Vec::new(),
            limit,
            finished_at: Timestamp::now(),
            timeline: put(ctx, &timeline)?,
        };
        let passed = report.releasable();
        let ready = crate::encode(&Finished {
            source_map: run.source_map,
            report,
            draft: run.draft,
        })?;
        if !passed {
            return Ok(Step::Ready(ready));
        }
        // A push can change the suite or permissions without changing any
        // entries. Use the immutable trial, even if another push raced us.
        let trial = load::<Trial>(ctx, run.trial)?;
        let tested = Pushed {
            capabilities: trial.manifest.capabilities,
            secrets: trial.manifest.secrets,
            scenario: (run.suite == SuiteBy::Author).then_some(trial.scenario),
        };
        Ok(Step::prepared(ready, tested, |_| Ok(())))
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &TestInput,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        let finished: Finished = serde_json::from_value(ready)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid test report"))?;
        let network = super::network(ctx)?;
        let mut known = record(ctx, tx, network, &input.key)?;
        if let Some(pin) = &finished.source_map {
            pin.authorize(ctx, tx)?;
            known
                .candidate_sources
                .insert(finished.report.digest.to_string(), pin.clone());
        }
        // Nobody else can save while this transaction holds the writer.
        let report = finished.settle(drafted_now(ctx, input, &known)?);
        // A later failure must still veto a launch after this report ages
        // out of the recent list. A pass never certifies a different build.
        if let Some(candidate) = &report.candidate {
            let template = Pushed {
                capabilities: known.template.capabilities(),
                secrets: Vec::new(),
                scenario: None,
            };
            for published in &mut known.published {
                if published.definition == candidate.definition
                    && published.seed.is_none_or(|seed| seed == candidate.seed)
                {
                    if report.releasable() {
                        let tested = ctx.service::<Arc<Pushed>>()?;
                        if tested.as_ref() == published.pushed.as_ref().unwrap_or(&template) {
                            published.verified = Some(report.digest);
                        }
                    } else if published.verified == Some(report.digest) {
                        published.verified = None;
                    }
                }
            }
        }
        known.reports.insert(0, report);
        known.reports.truncate(MAX_REPORTS);
        save(tx, network, &input.key, known)?;
        Ok(None)
    }
}

fn wait(run: &Run) -> Result<Step, ApiError> {
    Ok(Step::Yield {
        checkpoint: crate::encode(run)?,
        retry_after: POLL,
    })
}

fn begin(ctx: &Context, input: &TestInput) -> Result<Step, ApiError> {
    let id = OperationId::generate();
    let draft = tested(ctx, input)?;
    let state = store(ctx)?.read(|tx| Ok(definition(ctx, tx, input)?))?;
    if tested(ctx, input)? != draft {
        // Somebody saved in between. Begin again with one version.
        return Ok(Step::Yield {
            checkpoint: Value::Null,
            retry_after: POLL,
        });
    }
    let (now, pinned) = match state {
        Ok(now) => now,
        Err(problems) => {
            let network = super::network(ctx)?;
            let known = store(ctx)?.read(|tx| Ok(record(ctx, tx, network, &input.key)?))?;
            let skipped = |name| level(name, Check::fail("did not run"));
            let report = Report {
                id,
                suite: SuiteBy::of(known.pushed.as_ref().and_then(|p| p.scenario.as_ref())),
                candidate: None,
                digest: super::hash(&problems)?,
                levels: vec![
                    level(
                        Level::Definition,
                        Check::fail(format!("{} problems", problems.len())),
                    ),
                    skipped(Level::Build),
                    skipped(Level::Startup),
                    skipped(Level::Playability),
                    skipped(Level::Release),
                ],
                problems,
                limit: None,
                finished_at: Timestamp::now(),
                timeline: put(ctx, &Vec::<Moment>::new())?,
            };
            return Ok(Step::Ready(crate::encode(&Finished {
                report,
                draft,
                source_map: known.source_map,
            })?));
        }
    };
    let component = now.candidate.component;
    let build = if !pinned {
        Check::fail("the game names another component than its development build")
    } else if store(ctx)?.blobs().verify(component).is_err() {
        Check::fail("the component is missing or damaged")
    } else {
        Check::pass(format!("component {}", now.guest.version))
    };
    let trial = Trial {
        component,
        world: now.candidate.world,
        dynamic_light: now.dynamic_light,
        items: now.trial_items,
        seed: now.candidate.seed,
        manifest: now.guest,
        scenario: now.scenario,
    };
    let run = Run {
        source_map: now.source_map,
        id,
        suite: now.suite,
        candidate: now.candidate,
        digest: now.digest,
        draft,
        build,
        trial: put(ctx, &trial)?,
        percent: 1,
    };
    Ok(Step::Progress {
        percent: 1,
        checkpoint: crate::encode(&run)?,
    })
}

/// Select a report. The newest one if no ID is given.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReportRef {
    /// Game key.
    key: String,
    /// Report to read.
    #[serde(default)]
    id: Option<OperationId>,
}

/// A report with its timeline.
#[derive(Debug, Serialize, JsonSchema)]
struct ReportView {
    #[serde(skip)]
    source_map: Option<Pin>,
    /// Result by level, and what it is evidence for.
    report: Report,
    /// Whether every level passed.
    passed: bool,
    /// Transitions and effects of the run, oldest first.
    timeline: Vec<Moment>,
}

struct GetReport;

impl Operation for GetReport {
    type Input = ReportRef;
    type Output = ReportView;
    const NAME: &'static str = "game.report";
    const SUMMARY: &'static str = "Read a test report with its timeline of transitions and effects";
    const DESCRIPTION: &'static str = "The report names the definition, component, map, runtime, suite and seed it is evidence for. It says nothing about any other candidate.";
    const CAPABILITY: &'static str = READ;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for GetReport {
    fn read_check(output: &ReportView) -> Option<crate::ReadCheck> {
        let pin = output.source_map.clone()?;
        Some(Arc::new(move |ctx, tx| pin.authorize(ctx, tx)))
    }

    async fn execute(&self, ctx: &Context, input: ReportRef) -> Result<ReportView, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let network = super::network(&ctx)?;
            let (report, source_map) = store(&ctx)?.read(|tx| {
                let known = record(&ctx, tx, network, &input.key)?;
                let report = known
                    .reports
                    .into_iter()
                    .find(|report| input.id.is_none_or(|id| report.id == id))
                    .ok_or_else(|| {
                        conflict("No such report").with_guidance("Start one with game.test.")
                    })?;
                let source = known
                    .candidate_sources
                    .get(&report.digest.to_string())
                    .cloned();
                if let Some(pin) = &source {
                    pin.authorize(&ctx, tx)?;
                }
                Ok((report, source))
            })?;
            Ok(ReportView {
                source_map,
                passed: report.passed(),
                timeline: load(&ctx, report.timeline)?,
                report,
            })
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Game reader stopped"))?
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_job(Test)?;
    registry.register_read(GetReport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_compiler_does_not_decide_about_a_game() {
        assert_eq!(verdict(Ok(())).map(|check| check.passed), Some(true));
        let refused = |code| verdict(Err(ApiError::new(code, "refused")));
        let broken = refused(ErrorCode::InvalidInput);
        assert_eq!(broken.map(|check| check.passed), Some(false));
        assert_eq!(refused(ErrorCode::RateLimited), None);
    }
    #[test]
    fn a_draft_saved_before_the_report_is_written_fails_the_release_level() {
        let draft = DraftId::generate();
        let settle = |now| {
            let levels = [
                Level::Definition,
                Level::Build,
                Level::Startup,
                Level::Playability,
                Level::Release,
            ];
            let report = Report {
                id: OperationId::generate(),
                suite: SuiteBy::of(None),
                candidate: None,
                digest: BlobId::digest(b"game"),
                levels: levels.map(|name| level(name, Check::pass("ok"))).into(),
                problems: Vec::new(),
                limit: None,
                finished_at: Timestamp::now(),
                timeline: BlobId::digest(b"timeline"),
            };
            let draft = Some((draft, 3));
            let ready = crate::encode(&Finished {
                report,
                draft,
                source_map: None,
            })
            .unwrap();
            let finished: Finished = serde_json::from_value(ready).unwrap();
            finished.settle(now)
        };
        assert!(settle(Some((draft, 3))).passed());
        for now in [Some((draft, 4)), Some((DraftId::generate(), 3)), None] {
            let report = settle(now);
            assert!(!report.passed() && report.reached(Level::Playability));
        }
    }
}
