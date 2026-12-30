//! Management operations for authoring and delivery. A restricted consumer
//! grant must never confer access to draft identities or other consumers.

use atoll_types::{Cursor, InstanceId, Page, ReleaseId};

use super::*;
use crate::{
    ContentKey, Environment, ListFilter, ReleaseKind, builtin,
    distribution::{Phase, rollout},
};

/// Settings and active release of an exact environment.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetEnvironment {
    environment: String,
}

impl Query for GetEnvironment {
    type Output = Environment;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Environment> {
        read::authoring(grant)?;
        Ok(release::environment(tx, cms.network, &self.environment)?)
    }
}

/// A deployment progress page for one destination.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListConsumers {
    environment: String,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// Latest server acknowledgement from the authenticated deployment snapshot.
/// The request cannot supply this evidence.
#[derive(Clone, Debug)]
pub struct ServerDelivery {
    /// Consumer name registered by the node.
    pub instance: InstanceId,
    /// Exact release the node is asked to prepare.
    pub desired: ReleaseId,
    /// Release reported on this generation's current heartbeat.
    pub active: Option<ReleaseId>,
    /// Failed activation and its public reason.
    pub rejected: Option<(ReleaseId, String)>,
    /// Publication that could not reach the server, with the public cause.
    pub blocked: Option<(ReleaseId, String)>,
    /// Description of this supervised deployment.
    pub server: ServerDeployment,
}

/// How a followed release reaches an individual server.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ServerDeployment {
    /// Group that owns the server.
    pub group: String,
    /// Process lifetime, distinct from a Kraken release generation.
    pub generation: u64,
    /// The latest rollout switched this server in play.
    pub live: bool,
    /// Why the rollout needed to replace a server, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement_reason: Option<String>,
}

/// Independent high water marks. An absent acknowledgement is never a zero.
/// Expose the public reason, excluding diagnostic details and trace information.
#[derive(Serialize, JsonSchema)]
pub struct Delivery {
    consumer: String,
    desired: u64,
    downloaded: Option<u64>,
    staged: Option<u64>,
    active: Option<u64>,
    /// Release of the active generation, absent before the first activation
    /// and after retention removed it.
    active_release: Option<ReleaseId>,
    rejected: Option<u64>,
    reason: Option<String>,
    /// The controller could not deliver this generation to the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<ServerDeployment>,
}

// Read each immutable manifest at most once, even for many replicas of a
// single large release. An assignment never leaks into another environment.
fn deployments(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    environment: &str,
) -> Result<BTreeMap<String, Delivery>> {
    let mut generations = BTreeMap::new();
    let mut generation = |id| -> Result<Option<u64>> {
        if let Some(value) = generations.get(&id) {
            return Ok(*value);
        }
        // Historical acknowledgements can outlive retention. Omit a missing
        // pin like a missing hub generation, without hiding other consumers.
        let value = tx
            .get(release::RELEASES, &(cms.network, id))?
            .filter(|row| row.value.environment == environment)
            .map(|row| row.value.generation);
        generations.insert(id, value);
        Ok(value)
    };
    let mut rows = BTreeMap::new();
    for server in &cms.servers {
        let Some(mut desired) = generation(server.desired)? else {
            continue;
        };
        let active = server.active.map(&mut generation).transpose()?.flatten();
        let rejected = server
            .rejected
            .as_ref()
            .map(|(id, _)| generation(*id))
            .transpose()?
            .flatten();
        let mut blocked_reason = None;
        if let Some((id, message)) = &server.blocked
            && let Some(target) = generation(*id)?
        {
            desired = target;
            if rejected != Some(target) {
                blocked_reason = Some(message.clone());
            }
        }
        let consumer = server.instance.to_string();
        // A confirmed activation proves both earlier phases. Never infer
        // either of them merely from a successful node.content request.
        rows.insert(
            consumer.clone(),
            Delivery {
                consumer,
                desired,
                downloaded: active,
                staged: active,
                active,
                active_release: server.active.filter(|_| active.is_some()),
                rejected,
                reason: server
                    .rejected
                    .as_ref()
                    .filter(|_| rejected.is_some())
                    .map(|(_, reason)| reason.clone()),
                blocked_reason,
                server: Some(server.server.clone()),
            },
        );
    }
    Ok(rows)
}

impl Query for ListConsumers {
    type Output = Page<Delivery>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        read::authoring(grant)?;
        let env = release::environment(tx, cms.network, &self.environment)?;
        let scope = (cms.network, env.name);
        let index = tx.get(rollout::CONSUMERS, &scope)?;
        let version = index.as_ref().map(|row| row.version);
        let mut managed = deployments(tx, cms, &scope.1)?;
        let mut all = index.map(|row| row.value).unwrap_or_default();
        all.extend(managed.keys().cloned());
        let names = search::page(
            all.into_iter(),
            self.limit,
            self.cursor.as_ref(),
            (&scope, version, managed.keys().collect::<Vec<_>>()),
        )?;
        let mut items = Vec::new();
        for consumer in names.items {
            if let Some(row) = managed.remove(&consumer) {
                items.push(row);
                continue;
            }
            let state = tx
                .get(rollout::STATUS, &(scope.clone(), consumer.clone()))?
                .ok_or_else(missing)?
                .value;
            let reason = state.rejected.as_ref().and_then(|ack| match &ack.phase {
                Phase::Rejected(e) => Some(e.message.clone()),
                _ => None,
            });
            let active = state.active.map(|ack| ack.generation);
            let active_release = match active {
                Some(generation) => tx
                    .get(
                        release::GENERATIONS,
                        &(cms.network, scope.1.clone(), generation),
                    )?
                    .map(|row| row.value),
                None => None,
            };
            items.push(Delivery {
                consumer,
                desired: state.desired,
                downloaded: state.downloaded.map(|ack| ack.generation),
                staged: state.staged.map(|ack| ack.generation),
                active,
                active_release,
                rejected: state.rejected.map(|ack| ack.generation),
                reason,
                blocked_reason: None,
                server: None,
            });
        }
        Ok(Page {
            items,
            next_cursor: names.next_cursor,
        })
    }
}

/// Proposals targeting the requested environment, newest identities first.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListDrafts {
    environment: String,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// Searchable metadata only. Read a payload or discussion separately.
#[derive(Serialize, JsonSchema)]
pub struct Proposal {
    #[serde(flatten)]
    draft: DraftSummary,
    name: String,
    source_release: Option<ReleaseId>,
    changes: Vec<ChangedEntry>,
}

#[derive(Serialize, JsonSchema)]
struct ChangedEntry {
    #[serde(flatten)]
    entry: EntrySummary,
    dependencies: Vec<crate::Dependency>,
}

impl Query for ListDrafts {
    type Output = Page<Proposal>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        read::authoring(grant)?;
        let n = cms.network;
        release::environment(tx, n, &self.environment)?;
        // Older stores may predate the optional retention inventory. Bind
        // continuations to this environment's draft versions, not to unrelated
        // activity on the installation-wide outbox.
        let mut keys = Vec::new();
        tx.visit(draft::DRAFTS, |(network, id), row| {
            if network == n
                && row.value.environment == self.environment
                && row.value.status != DraftStatus::Discarded
            {
                keys.push((id, row.version));
            }
            Ok(())
        })?;
        let page = search::page(
            keys.iter().rev().map(|(id, _)| *id),
            self.limit,
            self.cursor.as_ref(),
            (n, &self.environment, &keys),
        )?;
        let mut items = Vec::new();
        for id in page.items {
            let item = draft::draft(tx, n, id)?;
            let overlay = pending(tx, n, id)?;
            items.push(Proposal {
                draft: DraftSummary::from(&item),
                name: item.name,
                source_release: match item.kind {
                    ReleaseKind::Changes => None,
                    ReleaseKind::Promotion(source) | ReleaseKind::Rollback(source) => Some(source),
                },
                changes: overlay
                    .values()
                    .map(|row| ChangedEntry {
                        entry: row.into(),
                        dependencies: row.dependencies.clone(),
                    })
                    .collect(),
            });
        }
        Ok(Page {
            items,
            next_cursor: page.next_cursor,
        })
    }
}

/// Validate a proposed version and page through its compatibility with
/// current, live authoring heads. No registration or migration is performed.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckSchema {
    schema: Schema,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// One checked entry and its first field diagnostic, if any.
#[derive(Serialize, JsonSchema)]
pub struct CompatibilityCheck {
    id: ContentId,
    key: ContentKey,
    issue: Option<ApiError>,
}

impl Query for CheckSchema {
    type Output = Page<CompatibilityCheck>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        read::authoring(grant)?;
        let validator = self.schema.checked_validator()?;
        let n = cms.network;
        let version = tx.get(search::SEARCH_VERSION, &n)?.map(|row| row.version);
        let binding = search::binding((n, &self.schema, version))?;
        let cursor: Option<Cursor> = search::decode(self.cursor.as_ref(), binding)?;
        let page = check_page(
            tx,
            cms,
            &self.schema,
            &validator,
            search::limit(self.limit)?,
            cursor.as_ref(),
        )?;
        Ok(Page {
            items: page.items,
            next_cursor: page
                .next_cursor
                .map(|cursor| search::encode(binding, cursor))
                .transpose()?,
        })
    }
}

fn check_page(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    schema: &Schema,
    validator: &jsonschema::Validator,
    limit: usize,
    cursor: Option<&Cursor>,
) -> Result<Page<CompatibilityCheck>> {
    let rows = storage::list(
        tx,
        cms.network,
        &ListFilter::Schema(schema.id.clone()),
        limit,
        cursor,
    )?;
    let mut items = Vec::with_capacity(rows.items.len());
    for mut row in rows.items {
        let payload = cms.payload(row.digest)?;
        // As in Schema::validate, these historical payloads have already
        // passed author authorization. This scan does not edit any entry.
        let result = schema
            .validate_with(validator, row.id, &payload, &|_| true, |edges, issues| {
                Ok(storage::check_edges(
                    tx,
                    cms.network,
                    row.id,
                    true,
                    edges,
                    &BTreeMap::new(),
                    issues,
                )?)
            })
            .and_then(|edges| {
                row.dependencies = edges;
                row.parent = Some(row.revision);
                storage::check_dependencies(tx, cms.network, &row, &BTreeMap::new())
                    .map_err(Into::into)
            });
        let issue = match result {
            Err(e) if e.code == ErrorCode::InvalidInput => Some(e),
            Err(e) => return Err(e),
            Ok(()) => None,
        };
        items.push(CompatibilityCheck {
            id: row.id,
            key: row.key,
            issue,
        });
    }
    Ok(Page {
        items,
        next_cursor: rows.next_cursor,
    })
}

/// Register one immutable custom definition without migrating existing pins.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterSchema {
    schema: Schema,
}

impl Change for RegisterSchema {
    type Output = GetSchema;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<GetSchema>> {
        actor.require_staff()?;
        let n = cms.network;
        let schema = &self.schema;
        let validator = schema.checked_validator()?;
        let key = (n, schema.id.clone(), schema.version);
        if tx.get(storage::SCHEMAS, &key)?.is_some() {
            let mut error = release::conflict("this schema version is already registered");
            error.details =
                json!({"path":"/version", "schema":schema.id, "version":schema.version});
            return Err(error);
        }
        // These types have their own validators, renderer bindings or
        // compiler contracts. A custom document cannot install one of them.
        if builtin::validation::supported(&schema.id, schema.version)
            || matches!(
                schema.id.as_str(),
                builtin::MESSAGE
                    | builtin::SIDEBAR
                    | builtin::TAB_LIST
                    | builtin::MOTD
                    | builtin::SERVER_LIST
                    | builtin::FURNITURE
                    | builtin::ITEM
                    | builtin::BLOCK
                    | builtin::FONT
                    | builtin::HUD
                    | builtin::MOB
                    | builtin::RIG
                    | builtin::SOUND
                    | builtin::SOUND_EMITTER
                    | builtin::SCENE
            )
        {
            let mut error = invalid("choose a custom schema ID outside the built-in families");
            error.details = json!({"path":"/id", "schema":schema.id});
            return Err(error);
        }

        // Apply repeats this complete scan under the writer. Never trust a
        // client-supplied check, a partial first page or an old plan.
        let mut cursor = None;
        let mut checked = 0usize;
        loop {
            let page = check_page(tx, cms, schema, &validator, 32, cursor.as_ref())?;
            checked += page.items.len();
            for item in page.items {
                if let Some(mut issue) = item.issue {
                    issue.details["id"] = json!(item.id);
                    issue.details["key"] = json!(item.key);
                    issue.details["schema"] = json!(schema.id);
                    issue.details["version"] = json!(schema.version);
                    return Err(issue);
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let version = tx.get(search::SEARCH_VERSION, &n)?.map(|row| row.version);
        let observed = json!({"schema":schema, "heads":version});
        let mut impact = impact(
            n,
            json!({"schema":schema.id, "version":schema.version, "checked":checked}),
        );
        impact.recovery = vec![
            "Registered versions are immutable. Register a new version for corrections.".into(),
        ];
        let definition = schema.clone();
        Ok(Prepared::new(observed, impact, move |tx| {
            crate::install(tx, n, std::slice::from_ref(&definition), false)?;
            Ok(GetSchema::from(&definition))
        })
        .tracking(history::Resource::Catalog))
    }
}

#[cfg(test)]
mod tests {
    use crate::distribution::ConsumerKind;
    use atoll_store::{Storage, Store};

    use super::*;

    fn query<I: Query>(cms: &Kraken, input: Value, grant: Option<&Grant>) -> Result<Value> {
        let input: I = serde_json::from_value(input).unwrap();
        Ok(cms
            .store
            .read(|tx| Ok(json!(input.query(tx, cms, grant)?)))?)
    }

    #[test]
    fn builtin_installation_enables_menu_drafts_and_repeats_safely() {
        let dir = tempfile::tempdir().unwrap();
        let cms = Kraken::new(Store::open(dir.path()).unwrap(), NetworkId::generate());
        fn run<C: Change>(cms: &Kraken, change: C, actor: Actor) -> Result<serde_json::Value> {
            let prepared = cms
                .store
                .read(|tx| Ok(change.preview(tx, cms, actor)))
                .unwrap()?;
            let output = cms.store.write(|tx| Ok((prepared.apply)(tx))).unwrap()?;
            Ok(serde_json::to_value(output).unwrap())
        }
        use super::super::search::{
            InstallGameplaySchemas, InstallInteractionSchemas, InstallPackSchemas,
        };
        let staff = Actor {
            account: AccountId::generate(),
            agent: None,
            staff: true,
        };
        let delegated = Actor {
            agent: Some(TokenId::generate()),
            ..staff
        };
        let install = |actor| run(&cms, InstallInteractionSchemas {}, actor);
        assert_eq!(install(delegated).unwrap_err().code, ErrorCode::Forbidden);
        assert_eq!(
            install(staff).unwrap()["added"],
            json!([builtin::MENU, builtin::NPC, builtin::HOLOGRAM])
        );
        // A repeat installs nothing new and succeeds.
        assert_eq!(install(staff).unwrap()["added"], json!([]));
        for added in [
            json!([
                builtin::GAME,
                builtin::MAP,
                builtin::KIT,
                builtin::REWARD,
                builtin::NETWORK_SETTINGS
            ]),
            json!([]),
        ] {
            assert_eq!(
                run(&cms, InstallGameplaySchemas {}, staff).unwrap()["added"],
                added
            );
        }
        run(&cms, InstallPackSchemas {}, staff).unwrap();
        let icon = cms
            .create(
                "hub:ticket".parse().unwrap(),
                builtin::ITEM,
                1,
                json!({
                    "display_name": [{"text": "Ticket"}], "material": "minecraft:paper",
                    "model": {"path": "hub:ticket.json", "hash": "1".repeat(64)}
                }),
            )
            .unwrap();
        cms.create(
            "hub:shop".parse().unwrap(),
            builtin::MENU,
            builtin::INTERACTION_VERSION,
            json!({
                "locales": {"network_default": "en", "required": []},
                "pages": [{
                    "title": {"translations": {"de": "Laden"}, "packaged": "Shop"},
                    "rows": 1,
                    "slots": [{"index": 0, "item": icon.id,
                        "label": {"translations": {}, "packaged": "Ticket"}}]
                }]
            }),
        )
        .unwrap();
    }

    #[test]
    fn management_reads_reject_distribution_grants_and_isolate_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cms = Kraken::new(store.clone(), NetworkId::generate());
        let elsewhere = Kraken::new(store, NetworkId::generate());
        let author = AccountId::generate();
        let row = cms.create_draft("dev", "Arrival", author).unwrap();
        cms.create_draft("staging", "Not development", author)
            .unwrap();
        elsewhere
            .create_draft("dev", "Other network", author)
            .unwrap();
        let args = json!({"environment":"dev"});
        let page = query::<ListDrafts>(&cms, args.clone(), None).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["draft_id"], json!(row.id));
        let grant = Grant::new("viewer", ConsumerKind::Studio, "dev");
        for result in [
            query::<ListDrafts>(&cms, args.clone(), Some(&grant)),
            query::<GetEnvironment>(&cms, args.clone(), Some(&grant)),
            query::<ListConsumers>(&cms, args, Some(&grant)),
            query::<CheckSchema>(
                &cms,
                json!({"schema":Schema::new("card",1,json!({}))}),
                Some(&grant),
            ),
        ] {
            assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
        }
    }

    #[test]
    fn a_missing_historical_rejection_does_not_hide_the_active_server() {
        let dir = tempfile::tempdir().unwrap();
        let cms = Kraken::new(Store::open(dir.path()).unwrap(), NetworkId::generate());
        cms.register_schema(Schema::new("card", 1, json!({"type":"object"})))
            .unwrap();
        let card = cms
            .create("hub:card".parse().unwrap(), "card", 1, json!({}))
            .unwrap();
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "First", author).unwrap();
        let draft = cms
            .save_draft(
                draft.id,
                draft.edit_version,
                &[crate::DraftEdit::Pin(card.reference())],
            )
            .unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let release = cms.publish(draft.id, candidate.digest, author).unwrap();
        let cms = cms.with_server_delivery(vec![ServerDelivery {
            instance: InstanceId::generate(),
            desired: release.release,
            active: Some(release.release),
            rejected: Some((ReleaseId::generate(), "Previous attempt failed.".into())),
            blocked: None,
            server: ServerDeployment {
                group: "hub".into(),
                generation: 1,
                live: true,
                replacement_reason: None,
            },
        }]);
        let page = query::<ListConsumers>(&cms, json!({"environment":"dev"}), None).unwrap();
        let server = &page["items"][0];
        assert_eq!(server["active_release"], json!(release.release));
        assert!(server["rejected"].is_null() && server["reason"].is_null());
    }

    #[test]
    fn compatibility_is_read_only_and_an_edit_invalidates_a_draft_page() {
        let dir = tempfile::tempdir().unwrap();
        let cms = Kraken::new(Store::open(dir.path()).unwrap(), NetworkId::generate());
        let schema = Schema::new("card", 1, json!({"type":"object"}));
        let report = query::<CheckSchema>(&cms, json!({"schema":schema}), None).unwrap();
        assert_eq!(report["items"], json!([]));
        assert!(cms.schema("card", 1).unwrap().is_none());
        let author = AccountId::generate();
        cms.create_draft("dev", "First", author).unwrap();
        cms.create_draft("dev", "Second", author).unwrap();
        let args = json!({"environment":"dev","limit":1});
        let first = query::<ListDrafts>(&cms, args.clone(), None).unwrap();
        let mut next = args;
        next["cursor"] = first["next_cursor"].clone();
        let last = query::<ListDrafts>(&cms, next.clone(), None).unwrap();
        assert_ne!(first["items"], last["items"]);
        assert!(last["next_cursor"].is_null());
        cms.create_draft("dev", "Third", author).unwrap();
        assert_eq!(
            query::<ListDrafts>(&cms, next, None).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
}
