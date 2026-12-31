//! Exact grants only. An assignment names an immutable role, so introducing a
//! new role cannot change the permissions of any existing assignment. Rights
//! that a part defines are the exception. They come and go with the part.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use atoll_ops::{
    auth::{Assignment, Role, Scope, builtin, private_target},
    build::MAPS_AUDIT,
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
};
use atoll_store::{
    ReadTransaction, Table, WriteTransaction, WriteTx,
    parts::{PartRight, RIGHTS},
};
use atoll_types::{ApiError, ErrorCode};

const CUSTOM: Table<str, Role> = Table::new("auth.roles", 1);
const NAMES: Table<(), BTreeSet<String>> = Table::new("auth.role_names", 1);
// Only an installation owner or administrator may choose a file on this host.
pub(crate) const PICTURE_SETTINGS: &str = "maps.pictures.manage";

/// Retired. Its account issued the API token that confirmed Discord links
/// before a signed interaction proved them. Existing assignments still name it.
pub(crate) const DISCORD_INTEGRATION: &str = "integration.discord";

/// Grants that no operation asks for any more. Put a grant here in the change
/// that removes its last operation, and never use the name again: custom roles
/// stored before may still hold it. Nobody holds a retired grant, so without
/// this such a role could be neither assigned nor taken away.
const RETIRED: &[&str] = &[
    // Confirmed Discord links before a signed interaction proved them.
    "discord.link",
];

static BUILTINS: LazyLock<BTreeMap<&str, Role>> = LazyLock::new(|| {
    let mut roles = BTreeMap::new();
    let mut add = |name: &'static str, extra: &[&str]| {
        let capabilities = [
            "system.read",
            "network.read",
            "network.discover",
            "auth.tokens",
            "jobs.read",
            "jobs.cancel",
            "plans.read",
            "plans.batch",
            "plans.approve",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .map(String::from)
        .collect();
        roles.insert(
            name,
            Role {
                name: name.into(),
                capabilities,
            },
        );
    };
    add("viewer", &[]);
    add(
        "supporter",
        &[
            "support.read",
            "insights.read",
            "support.respond",
            "support.notes",
            "players.read",
        ],
    );
    add(
        "moderator",
        &[
            "moderation.read",
            "moderation.evidence",
            "moderation.sanction",
            "moderation.chat",
            "moderation.observe",
            "players.read",
            "players.sessions",
            "moderation.assist",
            "support.read",
            "insights.read",
            "support.assign",
        ],
    );
    // Custom role names cannot contain dots. Adding a duty must never turn
    // an existing custom assignment into a more privileged built-in role.
    // Identity access is a separate assignment even for case reviewers.
    add(
        "duty.evidence",
        &["players.read", "moderation.evidence", "moderation.assist"],
    );
    add("duty.sanctions", &["players.read", "moderation.sanction"]);
    add("duty.appeals", &["players.read", "moderation.appeal"]);
    add("duty.privacy", &["privacy.export", "privacy.erase"]);
    // No content grant: tokens and linked characters could use it as well.
    add(
        "duty.audit",
        &[
            "audit.read",
            "cms.audit",
            MAPS_AUDIT,
            "insights.read",
            "insights.oversight",
        ],
    );
    add("duty.identity", &["players.read", "players.identity"]);
    add("duty.links", &["players.read", "players.links"]);
    add("duty.social", &["social.inspect", "social.moderate"]);
    add(DISCORD_INTEGRATION, &[]);
    add(
        "builder",
        &[
            "maps.read",
            "maps.write",
            "content.read",
            "content.write",
            "assistant.use",
        ],
    );
    add(
        "developer",
        &[
            "dev.debug",
            "network.write",
            "network.scale",
            "instance.logs",
            "instance.files",
            "content.read",
            "content.write",
            "cms.write",
            "assistant.use",
        ],
    );
    add(
        "admin",
        &[
            "dev.debug",
            "auth.admin",
            "audit.read",
            "insights.oversight",
            "network.write",
            "network.scale",
            "instance.logs",
            "instance.files",
            "instance.console",
            NODE_ASSIGNMENTS,
            NODE_REPORT,
            "content.read",
            "content.write",
            "content.publish",
            "cms.write",
            "cms.review",
            "cms.audit",
            "parts.read",
            "parts.manage",
            // Verified results also need the separate players.read duty.
            // The host still checks each delivery and payment.
            "interactions.read",
            "messages.send",
            "events.publish",
            "rewards.settle",
            "assistant.use",
            "assistant.manage",
            "maps.read",
            "maps.write",
            "maps.release",
            MAPS_AUDIT,
            PICTURE_SETTINGS,
            "webhooks.read",
            "webhooks.manage",
            "webhooks.replay",
            // Names the application whose signature proves a Discord account.
            "discord.manage",
            // Taking and checking backups is routine administration.
            // Changing where they go or deleting generations is not.
            "backups.read",
            "backups.run",
            "secrets.read",
            "secrets.manage",
            "moderation.assist.manage",
            "moderation.staff",
            "support.read",
            "insights.read",
            "support.assign",
            // Removes what players placed. An owner confirms every removal.
            "furniture.manage",
        ],
    );

    // Keep approval, appeals, permanent sanctions, privacy and audit
    // administration separate even from ordinary administrative duties.
    let mut capabilities: BTreeSet<_> = roles
        .values()
        .flat_map(|role| role.capabilities.iter().cloned())
        .collect();
    capabilities.extend(
        [
            "ops.production",
            "content.import",
            "webhooks.private",
            "assistant.private",
            "auth.agent_policy",
            "moderation.permanent",
            "audit.export",
            "audit.retention",
            "backups.manage",
            // A part can keep running unattended and can debit record
            // accounts. Require explicit delegation beyond the owner.
            "clock.schedule",
            "money.move",
        ]
        .map(String::from),
    );
    roles.insert(
        "owner",
        Role {
            name: "owner".into(),
            capabilities,
        },
    );
    roles
});

pub(crate) fn roles(state: &impl ReadTransaction) -> Result<Vec<Role>, ApiError> {
    let mut all: Vec<_> = BUILTINS.values().cloned().collect();
    if let Some(names) = state.get(NAMES, &())? {
        for name in names.value {
            all.push(role(state, &name)?);
        }
    }
    Ok(all)
}

pub(crate) fn role(state: &impl ReadTransaction, name: &str) -> Result<Role, ApiError> {
    if let Some(role) = BUILTINS.get(name) {
        return Ok(role.clone());
    }
    let mut role = state
        .get(CUSTOM, name)?
        .map(|r| r.value)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown role"))?;
    role.capabilities
        .retain(|grant| grant != PICTURE_SETTINGS && !RETIRED.contains(&grant.as_str()));
    Ok(role)
}

fn valid_segment(segment: &str) -> bool {
    segment.starts_with(|c: char| c.is_ascii_lowercase())
        && segment
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub(super) fn valid_grant(grant: &str) -> bool {
    // These describe a credential state, never a role.
    !matches!(
        grant,
        "auth.login" | "auth.logout" | "auth.password" | crate::credentials::CHOOSE_PASSWORD
    ) && grant.len() <= 128
        && grant.contains('.')
        && grant.split('.').all(valid_segment)
}

pub(crate) fn validate_new(state: &impl ReadTransaction, role: &Role) -> Result<(), ApiError> {
    if role.name.len() > 64
        || !role.name.split('-').all(valid_segment)
        || role.capabilities.len() > 256
        || role
            .capabilities
            .iter()
            .any(|grant| private_target(grant) || grant == PICTURE_SETTINGS)
        || !role.capabilities.iter().all(|grant| valid_grant(grant))
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Invalid role or capability",
        ));
    }
    if BUILTINS.contains_key(role.name.as_str()) || state.get(CUSTOM, &role.name)?.is_some() {
        return Err(ApiError::new(ErrorCode::Conflict, "Role already exists"));
    }
    Ok(())
}

pub(crate) fn insert(tx: &mut WriteTx, role: &Role) -> Result<(), ApiError> {
    validate_new(tx, role)?;
    tx.put(CUSTOM, &role.name, role, Some(0))?;
    let mut names = tx.get(NAMES, &())?.map(|row| row.value).unwrap_or_default();
    names.insert(role.name.clone());
    tx.put(NAMES, &(), &names, None)?;
    Ok(())
}

// Backups and the map picture source span every network. Apply this
// restriction both to the role being delegated and to the caller's grants.
pub(crate) fn role_in_scope(
    state: &impl ReadTransaction,
    name: &str,
    scope: Option<&Scope>,
) -> Result<Role, ApiError> {
    at_scope(state, role(state, name)?, scope)
}

/// What the role gives at this boundary, including the rights of the parts
/// installed there. An owner and an administrator hold every one of them. A
/// custom role holds those that its maker handed on in this network.
pub(crate) fn at_scope(
    state: &impl ReadTransaction,
    mut role: Role,
    scope: Option<&Scope>,
) -> Result<Role, ApiError> {
    if scope.is_some() {
        role.capabilities
            .retain(|grant| !grant.starts_with("backups.") && grant != PICTURE_SETTINGS);
    }
    let every = matches!(role.name.as_str(), "owner" | "admin");
    if !every && role.capabilities.iter().all(|grant| builtin(grant)) {
        return Ok(role);
    }
    let rights: Vec<_> = match scope {
        Some(Scope::Network(network)) => state
            .get(RIGHTS, network)?
            .map(|row| row.value)
            .into_iter()
            .collect(),
        // A role for the whole installation reaches every network.
        None => state
            .scan(RIGHTS)?
            .into_iter()
            .map(|(_, row)| row.value)
            .collect(),
        Some(_) => vec![],
    };
    if every {
        let names = rights.into_iter().flat_map(BTreeMap::into_keys);
        role.capabilities.extend(names);
    } else {
        let name = &role.name;
        role.capabilities.retain(|grant| {
            builtin(grant) || rights.iter().any(|network| held(network, grant, name))
        });
    }
    Ok(role)
}

fn held(rights: &BTreeMap<String, PartRight>, grant: &str, role: &str) -> bool {
    rights
        .get(grant)
        .is_some_and(|right| right.roles.contains(role))
}

/// Give a new role the rights of parts in the networks where its maker holds
/// them now. A part installed later adds nothing to the role, whatever names
/// it uses.
pub(crate) fn hand_on(tx: &mut WriteTx, role: &Role, maker: &[Assignment]) -> Result<(), ApiError> {
    if role.capabilities.iter().all(|grant| builtin(grant)) {
        return Ok(());
    }
    for (network, row) in tx.scan(RIGHTS)? {
        let grants = grants(tx, maker, Some(&Scope::Network(network)))?;
        let mut rights = row.value;
        let mut changed = false;
        for (name, right) in &mut rights {
            if role.capabilities.contains(name) && grants.contains(name) {
                changed |= right.roles.insert(role.name.clone());
            }
        }
        if changed {
            tx.put(RIGHTS, &network, &rights, Some(row.version))?;
        }
    }
    Ok(())
}

/// Take rights that ended in one network out of the custom roles. A role
/// keeps a name that it still holds in another network.
pub(crate) fn withdraw(tx: &mut WriteTx, ended: &BTreeSet<String>) -> Result<(), ApiError> {
    let networks = tx.scan(RIGHTS)?;
    let names = tx.get(NAMES, &())?.map(|row| row.value).unwrap_or_default();
    for name in names {
        let Some(mut row) = tx.get(CUSTOM, &name)? else {
            continue;
        };
        let before = row.value.capabilities.len();
        row.value.capabilities.retain(|grant| {
            !ended.contains(grant)
                || networks
                    .iter()
                    .any(|(_, rights)| held(&rights.value, grant, &name))
        });
        if row.value.capabilities.len() != before {
            tx.put(CUSTOM, &name, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

pub(crate) fn grants(
    state: &impl ReadTransaction,
    assignments: &[Assignment],
    scope: Option<&Scope>,
) -> Result<BTreeSet<String>, ApiError> {
    let mut effective = BTreeSet::new();
    for assignment in assignments {
        let scoped = assignment.scope.is_some();
        if scoped && assignment.scope.as_ref() != scope {
            continue;
        }
        let role = role_in_scope(state, &assignment.role, scope)?;
        effective.extend(role.capabilities.into_iter().filter(|grant| {
            if private_target(grant) {
                return !scoped && assignment.role == "owner";
            }
            !(scoped && (grant.starts_with("auth.") || grant.starts_with("audit.")))
        }));
    }
    // Older custom roles already included this access through network.read.
    // Compare like for like when delegating a built-in role or replacing
    // somebody's password, without changing the saved role.
    if effective.contains("network.read") {
        effective.insert("network.discover".into());
    }
    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::{Storage, Store};
    use atoll_types::{GroupId, NetworkId};

    #[test]
    fn staff_duties_and_production_approval_are_independent() {
        let has = |role: &str, grant: &str| BUILTINS[role].capabilities.contains(grant);
        assert!(has("moderator", "moderation.sanction"));
        assert!(!has("supporter", "moderation.sanction"));
        assert!(has("supporter", "support.respond"));
        assert!(!has("moderator", "support.respond"));
        assert!(has("supporter", "support.notes") && !has("supporter", "support.assign"));
        for role in ["moderator", "admin"] {
            assert!(has(role, "support.read") && has(role, "support.assign"));
            assert!(!has(role, "support.respond") && !has(role, "support.notes"));
        }
        assert!(!has("moderator", "moderation.appeal"));
        assert!(!has("moderator", "moderation.permanent"));
        assert!(has("admin", "auth.admin"));
        assert!(has("admin", "audit.read"));
        assert!(!has("admin", "audit.export"));
        // Whoever may read the audit log may see who built what and who
        // changed which content, nobody else.
        for &name in BUILTINS.keys() {
            assert_eq!(has(name, MAPS_AUDIT), has(name, "audit.read"), "{name}");
            assert_eq!(has(name, "cms.audit"), has(name, "audit.read"), "{name}");
        }
        assert!(has("admin", "webhooks.manage"));
        assert!(!has("viewer", "webhooks.read"));
        for &name in BUILTINS.keys() {
            assert_eq!(has(name, "webhooks.private"), name == "owner");
            assert_eq!(has(name, "assistant.private"), name == "owner");
            assert_eq!(has(name, "ops.production"), name == "owner");
            assert_eq!(has(name, "clock.schedule"), name == "owner");
            assert_eq!(has(name, "money.move"), name == "owner");
            assert!(
                BUILTINS[name]
                    .capabilities
                    .is_subset(&BUILTINS["owner"].capabilities)
            );
            assert!(
                BUILTINS[name]
                    .capabilities
                    .iter()
                    .all(|grant| valid_grant(grant))
            );
        }
    }

    /// Capabilities that an operation requires but no staff role may carry.
    /// Every entry needs a reason; an unlisted ungranted capability is a
    /// defect (this is how Tern shipped with no role able to use it).
    const NOT_FOR_STAFF_ROLES: &[(&str, &str)] = &[
        (
            "auth.login",
            "credential state of the sign-in exchange, never a role grant (valid_grant refuses it)",
        ),
        (
            "auth.logout",
            "credential state of the sign-out exchange, never a role grant (valid_grant refuses it)",
        ),
        (
            "auth.password",
            "every signed-in session may change its own password, never a role grant (valid_grant refuses it)",
        ),
        (
            "social.read",
            "player-facing: issued to linked player sessions by players::links, not to staff",
        ),
        (
            "social.write",
            "player-facing: issued to linked player sessions by players::links, not to staff",
        ),
    ];

    #[test]
    fn every_operation_capability_is_granted_to_a_builtin_role_or_excused() {
        let registry = crate::registry().unwrap();
        let granted: BTreeSet<&str> = BUILTINS
            .values()
            .flat_map(|role| role.capabilities.iter().map(String::as_str))
            .collect();
        for (grant, reason) in NOT_FOR_STAFF_ROLES {
            assert!(!reason.is_empty(), "{grant} needs a reason");
            assert!(
                !granted.contains(grant),
                "{grant} is excused but a built-in role grants it; remove the exception"
            );
        }
        let excused: BTreeSet<&str> = NOT_FOR_STAFF_ROLES.iter().map(|(g, _)| *g).collect();
        let mut missing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut used = BTreeSet::new();
        for descriptor in registry.all_descriptors() {
            used.insert(descriptor.capability);
            if !granted.contains(descriptor.capability) && !excused.contains(descriptor.capability)
            {
                missing
                    .entry(descriptor.capability)
                    .or_default()
                    .push(descriptor.name);
            }
        }
        assert!(
            missing.is_empty(),
            "operations need capabilities that no built-in role grants: {missing:?}"
        );
        let stale: Vec<_> = excused.difference(&used).collect();
        assert!(stale.is_empty(), "excused but unused: {stale:?}");
        for grant in RETIRED {
            assert!(!granted.contains(grant) && !used.contains(grant), "{grant}");
        }
    }

    #[test]
    fn tern_roles_follow_the_ai_requirements() {
        let has = |role: &str, grant: &str| BUILTINS[role].capabilities.contains(grant);
        for role in ["admin", "developer", "builder", "owner"] {
            assert!(has(role, "assistant.use"), "{role}");
        }
        for role in ["admin", "owner"] {
            assert!(has(role, "assistant.manage"), "{role}");
        }
        for role in BUILTINS.keys().filter(|r| !["admin", "owner"].contains(r)) {
            assert!(!has(role, "assistant.manage"), "{role}");
        }
        for role in ["viewer", "supporter", "moderator"] {
            assert!(!has(role, "assistant.use"), "{role}");
        }
    }

    #[test]
    fn nobody_confirms_discord_links_and_only_admins_name_the_application() {
        for (&name, role) in BUILTINS.iter() {
            assert!(!role.capabilities.contains("discord.link"), "{name}");
            assert_eq!(
                role.capabilities.contains("discord.manage"),
                ["admin", "owner"].contains(&name),
                "{name}"
            );
        }
        assert_eq!(
            BUILTINS[DISCORD_INTEGRATION].capabilities,
            BUILTINS["viewer"].capabilities
        );
    }

    #[test]
    fn custom_roles_cannot_shadow_or_mutate_existing_roles() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let mut custom = Role {
            name: "map-reviewer".into(),
            capabilities: BTreeSet::from(["maps.release".into()]),
        };
        store.write(|tx| {
            assert!(insert(tx, &BUILTINS["owner"]).is_err());
            insert(tx, &custom)?;
            custom.capabilities.insert("auth.admin".into());
            assert!(insert(tx, &custom).is_err());
            Ok(())
        })?;
        store.read(|tx| {
            assert_eq!(roles(tx)?.len(), BUILTINS.len() + 1);
            assert!(!role(tx, &custom.name)?.capabilities.contains("auth.admin"));
            for bad in [
                "auth.login",
                "auth.logout",
                "auth.password",
                "auth.choose_password",
                "network.*",
                "maps",
                "maps..read",
                ".read",
            ] {
                assert!(!valid_grant(bad));
            }
            Ok(())
        })
    }

    #[test]
    fn a_custom_role_with_the_original_viewer_grants_can_still_give_viewer()
    -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let mut custom = BUILTINS["viewer"].clone();
        custom.name = "reader".into();
        custom.capabilities.remove("network.discover");
        store.write(|tx| {
            insert(tx, &custom)?;
            Ok(())
        })?;
        store.read(|tx| {
            let assignment = Assignment {
                role: custom.name.clone(),
                scope: None,
            };
            let held = grants(tx, &[assignment], None)?;
            assert_eq!(held, BUILTINS["viewer"].capabilities);
            assert_eq!(role(tx, &custom.name)?, custom);
            Ok(())
        })
    }

    #[test]
    fn only_installation_owners_and_admins_choose_map_picture_files() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        for (&name, role) in BUILTINS.iter() {
            assert_eq!(
                role.capabilities.contains(PICTURE_SETTINGS),
                matches!(name, "admin" | "owner"),
                "{name}"
            );
        }
        let custom = Role {
            name: "artist".into(),
            capabilities: [PICTURE_SETTINGS.into(), "maps.read".into()].into(),
        };
        store.write(|tx| {
            assert!(validate_new(tx, &custom).is_err());
            // A previously unknown string in an old role cannot gain power on upgrade.
            tx.put(CUSTOM, &custom.name, &custom, Some(0))?;
            assert!(
                !role(tx, &custom.name)?
                    .capabilities
                    .contains(PICTURE_SETTINGS)
            );
            Ok(())
        })
    }

    #[test]
    fn scoped_roles_cannot_confer_global_administration() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        store.read(|tx| {
            for scope in [
                Scope::Network(NetworkId::generate()),
                Scope::Group(GroupId::generate()),
                Scope::Namespace("build".into()),
            ] {
                let scoped = [Assignment {
                    role: "admin".into(),
                    scope: Some(scope.clone()),
                }];
                let allowed = grants(tx, &scoped, Some(&scope))?;
                assert!(allowed.contains("network.write"));
                assert!(allowed.contains(MAPS_AUDIT));
                assert!(!allowed.contains(PICTURE_SETTINGS));
                assert!(!allowed.iter().any(|grant| grant.starts_with("backups.")));
                let owner = [Assignment {
                    role: "owner".into(),
                    scope: None,
                }];
                assert!(grants(tx, &owner, None)?.contains("backups.manage"));
                assert!(!grants(tx, &owner, Some(&scope))?.contains(PICTURE_SETTINGS));
                assert!(
                    !grants(tx, &owner, Some(&scope))?
                        .iter()
                        .any(|grant| grant.starts_with("backups."))
                );
                assert!(!allowed.contains("auth.admin"));
                assert!(!allowed.contains("auth.tokens"));
                assert!(!allowed.contains("audit.read"));
                assert!(grants(tx, &scoped, None)?.is_empty());
                let other = Scope::Namespace("elsewhere".into());
                assert!(grants(tx, &scoped, Some(&other))?.is_empty());
                let global = [Assignment {
                    role: "viewer".into(),
                    scope: None,
                }];
                assert!(grants(tx, &global, Some(&scope))?.contains("network.read"));
            }
            Ok(())
        })
    }
}
