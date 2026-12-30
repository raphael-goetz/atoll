//! One private choice for the renderer host. The path never enters a public
//! plan, a receipt, an audit row, or a request to render an individual map.

use std::{
    env,
    path::{Path, PathBuf},
};

use atoll_mapgen::VanillaSource;
use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::GAME_VERSION;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, context::PICTURE_SETTINGS, encode,
};

const SETTINGS: Table<(), Stored> = Table::new("ops.map_picture_settings", 1);

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    source: VanillaSource,
    automatic: bool,
    // Checking a restored source gives failed attempts a fresh round while
    // preserving the generation of published and in-flight pictures.
    #[serde(default)]
    picture_generation: Option<u64>,
}

impl Stored {
    fn same_source(&self, other: &Self) -> Result<bool, ApiError> {
        Ok(self.automatic == other.automatic
            && crate::mutation::digest(&self.source)? == crate::mutation::digest(&other.source)?)
    }
}

/// An unset row leaves the host's default renderer configuration in force.
/// An explicit disable takes precedence over that default.
#[derive(Default)]
pub(super) struct Policy {
    pub generation: u64,
    pub round: u64,
    pub source: Option<VanillaSource>,
}

pub(super) fn policy(tx: &impl ReadTransaction) -> Result<Policy, ApiError> {
    Ok(tx
        .get(SETTINGS, &())?
        .map(|row| Policy {
            generation: row.value.picture_generation.unwrap_or(row.version),
            round: row.version,
            source: Some(row.value.source),
        })
        .unwrap_or_default())
}

#[cfg(test)]
pub(super) fn set_policy(
    tx: &mut WriteTx,
    source: VanillaSource,
    generation: u64,
) -> Result<(), ApiError> {
    let revision = tx.put(
        SETTINGS,
        &(),
        &Stored {
            source,
            automatic: false,
            picture_generation: None,
        },
        None,
    )?;
    assert_eq!(revision, generation);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Source {
    Disabled,
    Local,
    Mojang,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Choice {
    /// Use the palette, a local Minecraft Java client, or a verified download.
    source: Source,
    /// Absolute client JAR path on the computer running Atoll. Omit for launcher discovery.
    #[schemars(extend("writeOnly" = true))]
    path: Option<String>,
    /// Required for Mojang downloads. Only an interactive staff session may agree.
    #[serde(default)]
    accept_minecraft_eula: bool,
    /// Reject changes made since map.pictures.get, even before planning.
    expected_generation: Option<u64>,
    /// Verify the selected source and retry missing pictures without changing consent.
    #[serde(default)]
    check_again: bool,
}

#[derive(Serialize, JsonSchema)]
struct State {
    source: Source,
    /// Minecraft Java Edition version required by this installation.
    version: &'static str,
    /// Changes when the picture settings change. Zero before the first choice.
    generation: u64,
    /// Atoll found the local client in the launcher's versions folder.
    automatic: bool,
    /// A selected local file that needs attention. The path remains private.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

impl State {
    fn new(generation: u64, setting: Option<&Stored>) -> Self {
        Self {
            source: match setting.map(|s| &s.source) {
                None | Some(VanillaSource::Disabled) => Source::Disabled,
                Some(VanillaSource::Local { .. } | VanillaSource::Pinned { .. }) => Source::Local,
                Some(VanillaSource::Mojang { .. }) => Source::Mojang,
            },
            version: GAME_VERSION,
            generation,
            automatic: setting.is_some_and(|s| s.automatic),
            problem: None,
        }
    }
}

fn invalid(field: &str, message: impl Into<String>) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message);
    error.details = json!({"path":field});
    error
}

fn launcher(os: &str, home: Option<PathBuf>, roaming: Option<PathBuf>) -> Option<PathBuf> {
    let root = match os {
        "macos" => home?.join("Library/Application Support/minecraft"),
        "windows" => roaming
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.map(|dir| dir.join("AppData/Roaming")))?
            .join(".minecraft"),
        _ => home?.join(".minecraft"),
    };
    Some(
        root.join("versions")
            .join(GAME_VERSION)
            .join(format!("{GAME_VERSION}.jar")),
    )
}

// Reading a large JAR competes with the renderer for memory. Share its permit,
// and never acquire it from inside the registry's exclusive write transaction.
fn check(path: &Path) -> Result<BlobId, ApiError> {
    let _permit = super::PERMIT.lock().map_err(|_| super::unavailable())?;
    VanillaSource::check_local(path).map_err(|error| invalid("path", error.to_string()))
}

fn stale() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The map picture settings changed. Reload Settings and review the new choice.",
    )
}

impl Choice {
    fn validate(&self, ctx: &Context) -> Result<(), ApiError> {
        if ctx.principal.kind() != PrincipalKind::Staff || ctx.agent_surface().is_some() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Sign in to Studio to change Real blocks in map pictures under Settings.",
            ));
        }
        if self.check_again {
            if self.expected_generation.is_none()
                || self.path.is_some()
                || self.accept_minecraft_eula
                || self.source == Source::Disabled
            {
                return Err(invalid(
                    "check_again",
                    "Check the current source without changing the file or Minecraft EULA agreement.",
                ));
            }
            return Ok(());
        }
        if self.accept_minecraft_eula != (self.source == Source::Mojang) {
            return Err(invalid(
                "accept_minecraft_eula",
                if self.source == Source::Mojang {
                    "Accept the Minecraft EULA in Studio before downloading the client from Mojang."
                } else {
                    "Only agree to the Minecraft EULA here if you choose a download from Mojang."
                },
            ));
        }
        if self.source != Source::Local && self.path.is_some() {
            return Err(invalid(
                "path",
                "A file path is only used for Minecraft on this computer.",
            ));
        }
        Ok(())
    }

    fn resolve(&self, ctx: &Context) -> Result<Stored, ApiError> {
        if !self.check_again {
            return self.choose();
        }
        let store = &ctx.service::<WriteServices>()?.store;
        let row = store.read(|tx| tx.get(SETTINGS, &()))?.ok_or_else(stale)?;
        let saved = row.value;
        if Some(row.version) != self.expected_generation
            || self.source != State::new(row.version, Some(&saved)).source
        {
            return Err(stale());
        }
        // Launcher discovery follows the required game version. Explicit
        // paths stay pinned until the operator reviews a new file.
        let mut next = if saved.automatic {
            self.choose()?
        } else {
            match &saved.source {
                VanillaSource::Pinned { path, digest } => {
                    if check(path)? != *digest {
                        return Err(invalid(
                            "path",
                            atoll_mapgen::VanillaError::Replaced.to_string(),
                        ));
                    }
                }
                VanillaSource::Mojang {
                    accept_minecraft_eula: true,
                } => {}
                _ => return Err(stale()),
            }
            saved.clone()
        };
        if saved.same_source(&next)? {
            next.picture_generation = Some(saved.picture_generation.unwrap_or(row.version));
        }
        Ok(next)
    }

    fn choose(&self) -> Result<Stored, ApiError> {
        let source = match self.source {
            Source::Disabled => VanillaSource::Disabled,
            Source::Mojang => VanillaSource::Mojang {
                accept_minecraft_eula: self.accept_minecraft_eula,
            },
            Source::Local => {
                let path = match &self.path {
                    Some(path) => PathBuf::from(path),
                    None => launcher(
                        env::consts::OS,
                        env::home_dir(),
                        env::var_os("APPDATA").map(PathBuf::from),
                    )
                    .ok_or_else(|| {
                        invalid("path", atoll_mapgen::VanillaError::Local.to_string())
                    })?,
                };
                if !path.is_absolute()
                    || path
                        .to_str()
                        .is_none_or(|s| s.len() > 4096 || s.contains(char::is_control))
                {
                    return Err(invalid(
                        "path",
                        "Enter the full path to the Minecraft client JAR on the computer running Atoll.",
                    ));
                }
                VanillaSource::Pinned {
                    digest: check(&path)?,
                    path,
                }
            }
        };
        Ok(Stored {
            source,
            automatic: self.source == Source::Local && self.path.is_none(),
            picture_generation: None,
        })
    }
}

struct Inspect;
struct Configure;

impl Operation for Inspect {
    type Input = Empty;
    type Output = State;
    const NAME: &'static str = "map.pictures.get";
    const SUMMARY: &'static str = "Show how this installation draws map pictures";
    const DESCRIPTION: &'static str = "Show the shared texture source and required Minecraft Java version. Never returns the local path.";
    const CAPABILITY: &'static str = PICTURE_SETTINGS;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl Operation for Configure {
    type Input = Choice;
    type Output = State;
    const NAME: &'static str = "map.pictures.configure";
    const SUMMARY: &'static str = "Choose real blocks or palette colors for map pictures";
    const DESCRIPTION: &'static str = "Set the source for every network. Local paths are on the Atoll host. Mojang downloads require a person to accept the Minecraft EULA. Map pictures refresh in the background.";
    const CAPABILITY: &'static str = PICTURE_SETTINGS;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Inspect)?;
    registry.register_mutation(Configure)
}

impl ReadOperation for Inspect {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<State, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            let Some(row) = store.read(|tx| tx.get(SETTINGS, &()))? else {
                return Ok(State::new(0, None));
            };
            let mut state = State::new(row.version, Some(&row.value));
            // A broken source must never stop an administrator switching it off.
            if let VanillaSource::Pinned { path, digest } = &row.value.source {
                state.problem = match check(path) {
                    Err(error) => Some(error.message),
                    Ok(found) if found != *digest => {
                        Some(atoll_mapgen::VanillaError::Replaced.to_string())
                    }
                    Ok(_) => None,
                };
            }
            Ok(state)
        })
        .await
        .map_err(|_| super::unavailable())?
    }
}

// Staging failures travel to the preview so a lost reply can still be retried
// after the archive has moved. The registry checks a prior receipt first.
struct Staged(Result<Stored, ApiError>);

fn change(
    ctx: &Context,
    tx: &impl ReadTransaction,
    next: &Stored,
    check_again: bool,
) -> Result<(State, State), ApiError> {
    let current = tx.get(SETTINGS, &())?;
    let generation = current.as_ref().map_or(0, |row| row.version);
    let setting = current.as_ref().map(|row| &row.value);
    let before = State::new(generation, setting);
    // Saving the same choice must not put every existing map back on the queue.
    let changed = match setting {
        Some(current) => check_again || !current.same_source(next)?,
        None => !matches!(
            (
                &super::RenderService::from_context(ctx).config.vanilla,
                &next.source
            ),
            (VanillaSource::Disabled, VanillaSource::Disabled)
        ),
    };
    let revision = generation
        .checked_add(u64::from(changed))
        .ok_or_else(super::unavailable)?;
    let after = State::new(revision, Some(next));
    Ok((before, after))
}

impl Mutation for Configure {
    // Even a guessed path cannot be checked against a public plan fingerprint.
    const KEYED_FINGERPRINT: bool = true;

    fn normalized_input(input: &Choice, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn prepare(&self, ctx: &Context, input: &Choice) -> Result<Context, ApiError> {
        input.validate(ctx)?;
        Ok(ctx.clone().with_service(Staged(input.resolve(ctx))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Choice,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        input.validate(ctx)?;
        let next = match ctx.service::<Staged>() {
            Ok(staged) => staged.0.clone()?,
            // Plan and dry-run run on a read snapshot.
            Err(_) => input.resolve(ctx)?,
        };
        let (before, after) = change(ctx, tx, &next, input.check_again)?;
        if input
            .expected_generation
            .is_some_and(|generation| generation != before.generation)
        {
            return Err(stale());
        }
        let mut warnings = if next.picture_generation.is_some() {
            vec!["Atoll will try missing map pictures again and keep completed pictures.".into()]
        } else if before.generation == after.generation {
            Vec::new()
        } else if after.source == Source::Disabled {
            vec!["Atoll will redraw map pictures with palette colors.".into()]
        } else {
            vec!["Atoll will redraw map pictures in the background. Only signed-in staff with map access can see the Minecraft textures.".into()]
        };
        if after.source == Source::Mojang && !input.check_again {
            warnings.push("You are accepting the Minecraft EULA so Atoll can download the client from Mojang.".into());
        }
        Ok(Preview {
            // Pin the exact bytes selected by launcher discovery or an explicit
            // path. The registry includes this private observation in the plan.
            observed: encode((
                GAME_VERSION,
                before.generation,
                crate::mutation::digest(&next)?,
            ))?,
            impact: Impact {
                resources: vec!["map:pictures".into()],
                changes: json!({"before":before, "after":after}),
                warnings,
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Choice, tx: &mut WriteTx) -> Result<State, ApiError> {
        let next = ctx
            .service::<Staged>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        let (before, mut after) = change(ctx, tx, next, input.check_again)?;
        if before.generation != after.generation {
            after.generation = tx.put(SETTINGS, &(), next, Some(before.generation))?;
        }
        Ok(after)
    }
}

#[cfg(test)]
pub(super) use tests::check_again;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuditEvent, AuditSink, Authority, Call, Mode, Principal, audit};
    use atoll_store::Store;
    use atoll_types::TokenId;

    struct Access;

    impl Authority for Access {
        fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
            Ok(())
        }
    }

    impl AuditSink for Access {
        fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
            Ok(())
        }

        fn access(&self, _: &mut WriteTx, row: audit::AuditRow) -> Result<(), ApiError> {
            assert!(
                !serde_json::to_string(&row)
                    .unwrap()
                    .contains("private-file")
            );
            Ok(())
        }
    }

    fn actor(store: &Store, kind: PrincipalKind) -> Context {
        let principal = Principal::new("operator", [PICTURE_SETTINGS]).authenticated(
            kind,
            TokenId::generate(),
            Access,
        );
        Context::new(principal).with_service(WriteServices::new(store.clone(), Access))
    }

    async fn proposal(registry: &Registry, ctx: &Context, input: Value) -> Result<Call, ApiError> {
        let mut call = Call {
            input,
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan = registry
            .dispatch(&ctx.fresh(), Configure::NAME, call.clone())
            .await?;
        assert!(!plan.to_string().contains("private-file"));
        call.mode = Mode::Apply;
        call.plan_id = Some(serde_json::from_value(plan["plan_id"].clone()).unwrap());
        Ok(call)
    }

    pub(in crate::previews) async fn check_again(registry: &Registry, store: &Store) -> Value {
        let staff = actor(store, PrincipalKind::Staff);
        let retry = json!({"source":"mojang","expected_generation":1,"check_again":true});
        let apply = proposal(registry, &staff, retry).await.unwrap();
        registry
            .dispatch(&staff.fresh(), Configure::NAME, apply)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn picture_retry_uses_the_current_consent_and_requires_the_reviewed_generation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = Registry::standard().unwrap();
        let staff = actor(&store, PrincipalKind::Staff);
        let accepted = json!({"source":"mojang","accept_minecraft_eula":true});
        let enable = proposal(&registry, &staff, accepted).await.unwrap();
        registry
            .dispatch(&staff.fresh(), Configure::NAME, enable)
            .await
            .unwrap();
        let retry = json!({"source":"mojang","expected_generation":1,"check_again":true});
        let result = check_again(&registry, &store).await;
        assert_eq!(result["generation"], 2);
        assert_eq!(result["source"], "mojang");
        let current = store.read(|tx| Ok(policy(tx)?)).unwrap();
        assert_eq!((current.generation, current.round), (1, 2));
        assert!(proposal(&registry, &staff, retry).await.is_err());
    }

    #[tokio::test]
    async fn eula_needs_a_direct_staff_session_even_with_the_grant_and_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = Registry::standard().unwrap();
        let staff = actor(&store, PrincipalKind::Staff);
        let accepted = json!({"source":"mojang","accept_minecraft_eula":true});
        for input in [
            json!({"source":"mojang"}),
            json!({"source":"mojang","accept_minecraft_eula":false}),
        ] {
            assert_eq!(
                proposal(&registry, &staff, input).await.unwrap_err().code,
                ErrorCode::InvalidInput
            );
        }
        let apply = proposal(&registry, &staff, accepted.clone()).await.unwrap();
        for other in [
            actor(&store, PrincipalKind::Api),
            actor(&store, PrincipalKind::Agent),
            staff.clone().with_agent_surface("mcp"),
            staff.clone().with_agent_surface("assistant"),
        ] {
            let state = registry
                .dispatch(&other.fresh(), Inspect::NAME, Call::default())
                .await
                .unwrap();
            assert_eq!(
                state,
                json!({"version":GAME_VERSION,"source":"disabled","generation":0,"automatic":false})
            );
            assert_eq!(
                proposal(&registry, &other, accepted.clone())
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
            assert_eq!(
                registry
                    .dispatch(&other.fresh(), Configure::NAME, apply.clone())
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
        }
        let enabled = registry
            .dispatch(&staff, Configure::NAME, apply.clone())
            .await
            .unwrap();
        assert_eq!(enabled["source"], "mojang");
        assert_eq!(enabled["generation"], 1);
        assert_eq!(
            registry
                .dispatch(&staff, Configure::NAME, apply)
                .await
                .unwrap(),
            enabled
        );
        assert!(matches!(
            store.read(|tx| Ok(policy(tx)?.source)).unwrap(),
            Some(VanillaSource::Mojang {
                accept_minecraft_eula: true
            })
        ));
    }

    #[tokio::test]
    async fn picture_settings_require_a_person_for_every_change_even_with_a_staff_plan() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = Registry::standard().unwrap();
        let staff = actor(&store, PrincipalKind::Staff);
        let off = json!({"source":"disabled"});
        let apply = proposal(&registry, &staff, off.clone()).await.unwrap();
        for other in [
            actor(&store, PrincipalKind::Api),
            actor(&store, PrincipalKind::Agent),
            actor(&store, PrincipalKind::Local),
            staff.clone().with_agent_surface("mcp"),
            staff.clone().with_agent_surface("assistant"),
        ] {
            for input in [off.clone(), json!({"source":"local","path":"invalid"})] {
                assert_eq!(
                    proposal(&registry, &other, input).await.unwrap_err().code,
                    ErrorCode::Forbidden
                );
            }
            assert_eq!(
                registry
                    .dispatch(&other.fresh(), Configure::NAME, apply.clone())
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
        }
    }

    #[tokio::test]
    async fn picture_settings_are_hidden_and_refused_without_installation_access() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = Registry::standard().unwrap();
        let mut scoped = actor(&store, PrincipalKind::Staff);
        scoped.principal.scope = "network:example".into();
        let reader = Context::new(Principal::new("builder", ["maps.read", "maps.write"]))
            .with_service(WriteServices::new(store, Access));
        for ctx in [&scoped, &reader] {
            for op in [Inspect::NAME, Configure::NAME] {
                assert!(!registry.descriptors(&ctx.principal).any(|d| d.name == op));
                assert_eq!(
                    registry
                        .dispatch(ctx, op, Call::default())
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::Forbidden
                );
            }
        }
    }

    #[tokio::test]
    async fn disable_fences_pending_plans_and_a_repeat_does_not_queue_another_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = Registry::standard().unwrap();
        let staff = actor(&store, PrincipalKind::Staff);
        // Turning off a stock installation is a no-op, including for maps
        // published before the setting existed.
        let off = json!({"source":"disabled"});
        let disable = proposal(&registry, &staff, off.clone()).await.unwrap();
        let result = registry
            .dispatch(&staff.fresh(), Configure::NAME, disable)
            .await
            .unwrap();
        assert_eq!(result["generation"], 0);
        let mojang = json!({"source":"mojang","accept_minecraft_eula":true});
        let enable = proposal(&registry, &staff, mojang.clone()).await.unwrap();
        let stale = proposal(&registry, &staff, mojang).await.unwrap();
        assert!(store.read(|tx| Ok(policy(tx)?.source)).unwrap().is_none());
        registry
            .dispatch(&staff.fresh(), Configure::NAME, enable)
            .await
            .unwrap();
        for _ in 0..2 {
            let disable = proposal(&registry, &staff, off.clone()).await.unwrap();
            let state = registry
                .dispatch(&staff.fresh(), Configure::NAME, disable)
                .await
                .unwrap();
            assert_eq!(state["generation"], 2);
            assert_eq!(state["source"], "disabled");
        }
        let error = registry
            .dispatch(&staff.fresh(), Configure::NAME, stale)
            .await
            .unwrap_err();
        assert!(crate::is_stale_plan(&error));
        let outdated = json!({"source":"disabled","expected_generation":1});
        assert_eq!(
            proposal(&registry, &staff, outdated)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        assert!(matches!(
            store.read(|tx| Ok(policy(tx)?.source)).unwrap(),
            Some(VanillaSource::Disabled)
        ));
    }

    #[tokio::test]
    async fn missing_client_can_be_disabled_without_putting_its_path_in_audit_or_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let file = dir.path().join("private-file.jar");
        let registry = Registry::standard().unwrap();
        let staff = actor(&store, PrincipalKind::Staff);
        let input = json!({"source":"local","path": file});
        let schema = &registry.descriptor(Configure::NAME).unwrap().input_schema;
        assert_eq!(audit::redact(schema, &input)["path"], audit::REDACTED);
        let error = proposal(&registry, &staff, input.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(!error.message.contains("private-file"));
        std::fs::write(&file, b"invalid archive").unwrap();
        let error = proposal(&registry, &staff, input).await.unwrap_err();
        assert!(error.message.contains(GAME_VERSION));
        std::fs::remove_file(&file).unwrap();
        store
            .write(|tx| {
                Ok(set_policy(
                    tx,
                    VanillaSource::Pinned {
                        path: file,
                        digest: BlobId::digest(b"original"),
                    },
                    1,
                )?)
            })
            .unwrap();
        let result = registry
            .dispatch(&staff, Inspect::NAME, Call::default())
            .await
            .unwrap();
        assert_eq!(result["source"], "local");
        assert!(result["problem"].is_string());
        assert!(!result.to_string().contains("private-file"));
        let off = proposal(
            &registry,
            &staff,
            json!({"source":"disabled","expected_generation":1}),
        )
        .await
        .unwrap();
        let result = registry
            .dispatch(&staff.fresh(), Configure::NAME, off)
            .await
            .unwrap();
        assert_eq!(result["generation"], 2);
    }

    #[test]
    fn launcher_uses_the_matching_version_on_each_host() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let roaming = dir.path().join("roaming");
        let suffix = Path::new("versions")
            .join(GAME_VERSION)
            .join(format!("{GAME_VERSION}.jar"));
        for (os, root) in [
            ("windows", roaming.join(".minecraft")),
            ("linux", home.join(".minecraft")),
            ("macos", home.join("Library/Application Support/minecraft")),
        ] {
            assert_eq!(
                launcher(os, Some(home.clone()), Some(roaming.clone())),
                Some(root.join(&suffix))
            );
        }
        assert_eq!(
            launcher("windows", Some(home.clone()), None),
            Some(home.join("AppData/Roaming/.minecraft").join(suffix))
        );
    }
}
