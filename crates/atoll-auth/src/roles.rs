//! Exact grants only. An assignment names an immutable role, so introducing a
//! new role cannot change the permissions of any existing assignment.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use atoll_ops::{
    auth::{Assignment, Role, Scope},
    build::MAPS_AUDIT,
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
};
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};

const CUSTOM: Table<str, Role> = Table::new("auth.roles", 1);
const NAMES: Table<(), BTreeSet<String>> = Table::new("auth.role_names", 1);

/// Built-in role of the account behind the Discord integration's API token.
pub(crate) const DISCORD_INTEGRATION: &str = "integration.discord";

static BUILTINS: LazyLock<BTreeMap<&str, Role>> = LazyLock::new(|| {
    let mut roles = BTreeMap::new();
    let mut add = |name: &'static str, extra: &[&str]| {
        let capabilities = [
            "system.read",
            "network.read",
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
            "support.respond",
            "support.assign",
            "support.notes",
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
    add("duty.audit", &["audit.read", MAPS_AUDIT]);
    add("duty.identity", &["players.read", "players.identity"]);
    add("duty.links", &["players.read", "players.links"]);
    add("duty.social", &["social.inspect", "social.moderate"]);
    // Not a staff role: for the account that issues the API token of the
    // network's own Discord integration. Whoever may confirm a code can bind
    // any Discord account to its player, so no staff duty carries this grant.
    add(DISCORD_INTEGRATION, &["discord.link"]);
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
            "auth.admin",
            "audit.read",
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
            "assistant.use",
            "assistant.manage",
            "maps.read",
            "maps.write",
            "maps.release",
            MAPS_AUDIT,
            "webhooks.read",
            "webhooks.manage",
            "webhooks.replay",
            // Taking and checking backups is routine administration.
            // Changing where they go or deleting generations is not.
            "backups.read",
            "backups.run",
            "secrets.read",
            "secrets.manage",
            "moderation.assist.manage",
            "moderation.staff",
            "support.read",
            "support.respond",
            "support.assign",
            "support.notes",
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

/// Grants to reach loopback and private addresses from this host. Only an
/// owner of the whole installation holds them, never a custom or scoped role.
pub(crate) fn private_target(grant: &str) -> bool {
    matches!(grant, "webhooks.private" | "assistant.private")
}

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
    state
        .get(CUSTOM, name)?
        .map(|r| r.value)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown role"))
}

fn valid_segment(segment: &str) -> bool {
    segment.starts_with(|c: char| c.is_ascii_lowercase())
        && segment
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub(super) fn valid_grant(grant: &str) -> bool {
    // Login and logout describe a credential state, never a role.
    !matches!(grant, "auth.login" | "auth.logout")
        && grant.len() <= 128
        && grant.contains('.')
        && grant.split('.').all(valid_segment)
}

pub(crate) fn validate_new(state: &impl ReadTransaction, role: &Role) -> Result<(), ApiError> {
    if role.name.len() > 64
        || !role.name.split('-').all(valid_segment)
        || role.capabilities.len() > 256
        || role.capabilities.iter().any(|grant| private_target(grant))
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
        let role = role(state, &assignment.role)?;
        effective.extend(role.capabilities.into_iter().filter(|grant| {
            if private_target(grant) {
                return !scoped && assignment.role == "owner";
            }
            !(scoped && (grant.starts_with("auth.") || grant.starts_with("audit.")))
        }));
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
        // Moderators take over what supporters cannot solve.
        for grant in ["support.respond", "support.notes"] {
            assert!(has("supporter", grant) && has("moderator", grant));
        }
        for role in ["supporter", "moderator", "admin", "owner"] {
            assert_eq!(has(role, "support.assign"), role != "supporter");
        }
        assert!(!has("moderator", "moderation.appeal"));
        assert!(!has("moderator", "moderation.permanent"));
        assert!(has("admin", "auth.admin"));
        assert!(has("admin", "audit.read"));
        assert!(!has("admin", "audit.export"));
        // Whoever may read the audit log may see who built what, nobody else.
        for &name in BUILTINS.keys() {
            assert_eq!(has(name, MAPS_AUDIT), has(name, "audit.read"), "{name}");
        }
        assert!(has("admin", "webhooks.manage"));
        assert!(!has("viewer", "webhooks.read"));
        for &name in BUILTINS.keys() {
            assert_eq!(has(name, "webhooks.private"), name == "owner");
            assert_eq!(has(name, "assistant.private"), name == "owner");
            assert_eq!(has(name, "ops.production"), name == "owner");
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
    fn only_the_integration_role_and_the_delegating_owner_confirm_discord_links() {
        // The owner keeps the grant because role.assign and token.create only
        // hand on what the acting account holds.
        for (&name, role) in BUILTINS.iter() {
            assert_eq!(
                role.capabilities.contains("discord.link"),
                ["integration.discord", "owner"].contains(&name),
                "{name}"
            );
        }
        // Beyond the grants every role has, the integration can do nothing else.
        let extra: Vec<_> = BUILTINS["integration.discord"]
            .capabilities
            .difference(&BUILTINS["viewer"].capabilities)
            .collect();
        assert_eq!(extra, ["discord.link"]);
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
