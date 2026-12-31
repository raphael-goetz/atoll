//! What each kind of change says in the list of changes. An operation is the
//! only thing every reader may know about a change, so a line never names a
//! player, an amount or an outcome the operation does not settle by itself.

/// For an operation without a line, for example one of a newer Atoll.
const OTHER: &str = "changed something else";

/// One line for each kind of change a person can make, in the past tense and
/// without the person. Sorted by operation.
const LINES: &[(&str, &str)] = &[
    ("account.create", "added a team member"),
    ("account.disable", "removed a team member’s access"),
    ("account.enable", "let a team member back in"),
    ("account.password.change", "changed their password"),
    (
        "account.password.reset",
        "gave a team member a new password",
    ),
    ("actor.play", "played an animation in a game"),
    ("actor.remove", "removed an animated figure from a game"),
    ("actor.spawn", "placed an animated figure in a game"),
    ("actor.stop", "stopped an animation in a game"),
    ("agent.policy.set", "changed what AI assistants may do"),
    ("arena.match.close", "closed a round"),
    ("arena.match.create", "opened a round"),
    ("arena.match.game", "tried a game in a round"),
    ("arena.match.reset", "reset a round"),
    ("asset.register", "added a file for content"),
    ("assistant.configure", "changed how Tern is connected"),
    ("backup.configure", "changed the backup settings"),
    ("backup.create", "started a backup"),
    ("backup.prune", "deleted old backups"),
    ("build.abandon", "gave up unsaved building work"),
    ("build.cancel", "stopped a building edit"),
    ("build.edit", "changed blocks in a building project"),
    ("build.export", "saved part of a building project"),
    ("build.link", "asked for a code to join a building project"),
    ("build.redo", "repeated a building edit"),
    ("build.undo", "took back a building edit"),
    ("chat.config.update", "changed the chat rules"),
    ("dev.overlay.set", "changed what a tester sees in a game"),
    ("dev.profile.start", "started measuring a test server"),
    ("dev.profile.stop", "stopped measuring a test server"),
    ("discord.configure", "changed the Discord connection"),
    ("environment.create", "added a place to run servers"),
    ("furniture.remove", "removed furniture from a server"),
    ("game.build.push", "uploaded a new build of a game"),
    ("game.deploy", "put a game on its test server"),
    ("game.launch", "opened a game to players"),
    ("game.publish", "published a game"),
    ("game.reload", "tried a new build on a test server"),
    ("game.rollback", "went back to an earlier build of a game"),
    ("game.scaffold", "created a game or changed its settings"),
    ("game.test", "started a game test"),
    ("group.content.set", "changed which content a server uses"),
    ("group.create", "added a server"),
    ("group.deploy.begin", "started a lobby update"),
    ("group.deploy.cancel", "canceled a lobby update"),
    ("group.deploy.promote", "finished a lobby update"),
    ("group.rollout.begin", "started a server update"),
    ("group.rollout.rollback", "took back a server update"),
    ("group.scale", "changed how many servers run"),
    ("group.scaling.set", "changed when servers start"),
    ("hud.clear", "removed a display from a player’s screen"),
    ("hud.show", "showed a display on a player’s screen"),
    (
        "instance.console.send",
        "sent a console command to a server",
    ),
    ("instance.drain", "closed a server to new players"),
    ("instance.stop", "stopped a server"),
    ("item.deliver", "gave an item to a player"),
    ("job.cancel", "canceled a running job"),
    ("kraken.draft.add", "added something to a content draft"),
    ("kraken.draft.create", "started a content draft"),
    ("kraken.draft.discard", "discarded a content draft"),
    ("kraken.draft.patch", "changed a content draft"),
    (
        "kraken.draft.rename",
        "renamed something in a content draft",
    ),
    ("kraken.draft.tombstone", "marked content for removal"),
    (
        "kraken.entry.restore",
        "brought back earlier content in a draft",
    ),
    (
        "kraken.environment.configure",
        "changed who approves content",
    ),
    (
        "kraken.import.octopus.apply",
        "imported content from Octopus",
    ),
    (
        "kraken.release.promote",
        "submitted content for publication",
    ),
    ("kraken.release.publish", "published content"),
    ("kraken.release.restore", "asked to restore earlier content"),
    ("kraken.retention.apply", "deleted old content versions"),
    ("kraken.review.approve", "approved a content change"),
    ("kraken.review.comment", "commented on a content change"),
    ("kraken.review.request", "asked for a review of content"),
    (
        "kraken.review.request_changes",
        "asked for changes to content",
    ),
    ("kraken.rollout.finish", "ended a gradual content release"),
    (
        "kraken.rollout.schedule",
        "planned a gradual content release",
    ),
    (
        "kraken.schema.install_builtins",
        "added the built-in kinds of content",
    ),
    (
        "kraken.schema.install_gameplay",
        "added the kinds of content for games",
    ),
    (
        "kraken.schema.install_interactions",
        "added the kinds of content for menus",
    ),
    (
        "kraken.schema.install_packs",
        "added the kinds of content for items and looks",
    ),
    ("kraken.schema.register", "added a kind of content"),
    ("lobby.scaffold", "created a lobby"),
    ("map.access.set", "changed who may work on a map"),
    ("map.archive", "archived or restored a map"),
    ("map.branch", "started another version of a map"),
    ("map.candidate.review", "reviewed a map"),
    ("map.candidate.submit", "asked for a review of a map"),
    ("map.candidate.validate", "started a map check"),
    ("map.channel.promote", "changed which map version is used"),
    (
        "map.channel.rollback",
        "went back to an earlier map version",
    ),
    ("map.clone", "copied a map"),
    ("map.comment", "commented on a map"),
    ("map.create", "created a map"),
    ("map.dependencies.update", "changed what a map needs"),
    ("map.entry.save", "made a map available in the content"),
    ("map.import", "started a map import"),
    ("map.metadata.update", "changed a map’s markers or details"),
    ("map.pictures.configure", "changed the map picture settings"),
    ("map.release.configure", "changed how a map is checked"),
    ("map.release.publish", "published a map"),
    ("map.rename", "renamed a map"),
    ("map.render", "started a map picture"),
    ("map.template.publish", "published a map template"),
    ("menu.actions.approve", "allowed an action in menus"),
    ("menu.actions.revoke", "stopped an action in menus"),
    ("menu.close", "closed a player’s menu"),
    ("menu.open", "opened a menu for a player"),
    ("mob.clear", "removed mobs from a server"),
    ("mob.spawn", "placed a mob on a server"),
    ("moderation.appeal.decide", "answered an appeal"),
    ("moderation.appeal.file", "appealed a mute or ban"),
    (
        "moderation.assist.configure",
        "changed the AI help for reports",
    ),
    (
        "moderation.assist.review",
        "rated an AI suggestion on a report",
    ),
    (
        "moderation.assist.triage",
        "asked for AI help with a report",
    ),
    ("moderation.case.claim", "took a report"),
    ("moderation.case.comment", "added a note to a report"),
    ("moderation.case.open", "opened a report about a player"),
    ("moderation.case.reassign", "changed who handles a report"),
    ("moderation.case.report", "reported a player"),
    ("moderation.case.resolve", "closed a report"),
    (
        "moderation.staff.remove",
        "removed someone from the moderators",
    ),
    ("moderation.staff.set", "added or changed a moderator"),
    ("network.access.set", "changed who can join"),
    ("network.bedrock.set", "changed how Bedrock players join"),
    ("network.create", "created a network"),
    ("network.guest.add", "invited somebody to the network"),
    ("network.guest.remove", "took somebody off the guest list"),
    (
        "network.resources.set",
        "changed how much of the machine the network may use",
    ),
    (
        "network.time_zone.set",
        "changed in which time zone a new day begins",
    ),
    ("node.cordon", "changed if a machine takes new servers"),
    ("node.ports.set", "changed the ports of a machine"),
    ("node.register", "added a machine"),
    (
        "node.resources.set",
        "changed how much of a machine Atoll may use",
    ),
    (
        "observe.link",
        "asked for a code to link their Minecraft character",
    ),
    ("observe.start", "started watching a player"),
    ("observe.stop", "stopped watching a player"),
    ("pack.build", "built a resource pack"),
    ("pack.publish", "published a resource pack"),
    ("part.command.set", "turned a chat command on or off"),
    ("part.disable", "turned off a part"),
    ("part.enable", "turned on a part"),
    ("part.install", "installed a part"),
    ("part.problem.dismiss", "read about a problem of a part"),
    ("part.recipe.reset", "brought back the recipes of a part"),
    ("part.recipe.save", "changed a recipe"),
    ("part.remove", "removed a part"),
    ("part.replace", "changed a recipe step"),
    ("part.update", "updated a part"),
    (
        "player.link.confirm",
        "answered a request to link an account",
    ),
    (
        "player.link.start",
        "started linking an account to a player",
    ),
    ("player.unlink", "unlinked an account from a player"),
    ("privacy.erase", "erased a player’s data"),
    ("privacy.export", "exported a player’s data"),
    ("privacy.retention.change", "changed how long data is kept"),
    ("queue.settings.set", "changed how players wait"),
    (
        "reservation.limits.set",
        "changed how many players may join",
    ),
    ("role.assign", "changed a team member’s rights"),
    ("role.create", "created a role"),
    ("routing.policy.publish", "changed where players join"),
    ("sanction.issue", "kicked, muted, banned or warned a player"),
    ("sanction.reduce", "shortened a mute or ban"),
    ("sanction.revoke", "took back a mute, ban or warning"),
    ("scene.play", "started a scene for players"),
    ("scene.stop", "stopped a scene for players"),
    ("secret.delete", "deleted a stored key"),
    ("secret.set", "saved a key"),
    ("social.friend", "changed a friendship or block"),
    (
        "social.hide",
        "hid or showed a player in friends and parties",
    ),
    ("social.party", "changed a party"),
    ("social.preferences", "changed their friend settings"),
    ("support.assign", "gave a conversation to a team member"),
    ("support.claim", "took a conversation"),
    ("support.close", "closed a conversation"),
    (
        "support.escalate",
        "asked for more help with a conversation",
    ),
    ("support.note.add", "added a note to a conversation"),
    ("support.release", "gave back a conversation"),
    ("support.reopen", "reopened a conversation"),
    ("support.reply", "answered a player"),
    ("support.resolve", "marked a conversation as solved"),
    ("support.send", "wrote to the team"),
    ("support.wait", "changed who answers next in a conversation"),
    ("template.create", "added a server template"),
    ("template.publish", "published a server template"),
    ("token.create", "created an access token"),
    ("token.revoke", "revoked an access token"),
    ("token.rotate", "replaced an access token"),
    ("webhook.create", "added a webhook"),
    ("webhook.delete", "deleted a webhook"),
    ("webhook.disable", "turned off a webhook"),
    ("webhook.replay", "sent a webhook message again"),
    (
        "webhook.replay_failed",
        "sent failed webhook messages again",
    ),
    ("webhook.resume", "turned a webhook back on"),
    ("webhook.rotate", "replaced the secret of a webhook"),
    ("webhook.test", "sent a test to a webhook"),
    ("webhook.update", "changed a webhook"),
];

/// Not in the list on purpose. Signing in changes nothing, machines and the
/// scheduler report on their own, and the last two groups are steps of a
/// change that has a line itself.
const LEFT_OUT: &[&str] = &[
    "auth.login",
    "auth.logout",
    "group.reconcile",
    "group.rollout.advance",
    "node.enroll",
    "node.heartbeat",
    "node.live",
    "node.report",
    "node.results",
    "part.fetch",
    "plan.approve",
    "plan.batch",
    "upload.abort",
    "upload.append",
    "upload.begin",
    "upload.finish",
];

/// What somebody did, to be read after their name.
pub(crate) fn action(operation: &str) -> &'static str {
    LINES
        .binary_search_by_key(&operation, |(name, _)| *name)
        .ok()
        .and_then(|index| LINES.get(index))
        .map_or(OTHER, |(_, line)| line)
}

/// If a change belongs in the list at all.
pub(crate) fn listed(operation: &str) -> bool {
    !LEFT_OUT.contains(&operation)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_types::Risk;
    use std::collections::BTreeSet;

    #[test]
    fn every_change_the_host_knows_has_a_line_or_is_left_out_on_purpose() {
        let registry = atoll_auth::registry().unwrap();
        let writes: BTreeSet<String> = registry
            .all_descriptors()
            .filter(|contract| contract.risk != Risk::Read)
            .map(|contract| contract.name.to_owned())
            .collect();
        assert!(writes.len() > 100, "{}", writes.len());
        let silent: Vec<_> = writes
            .iter()
            .filter(|name| listed(name) && action(name) == OTHER)
            .collect();
        assert!(silent.is_empty(), "Write a line for {silent:?}");
        // `node.live` is a read today. It stays out if an older host lists it.
        let gone: Vec<_> = LINES
            .iter()
            .map(|(name, _)| *name)
            .chain(LEFT_OUT.iter().copied().filter(|name| *name != "node.live"))
            .filter(|name| !writes.contains(*name))
            .collect();
        assert!(gone.is_empty(), "The host has no such change: {gone:?}");
    }

    #[test]
    fn lines_are_sorted_single_and_free_of_the_words_of_the_code() {
        assert!(LINES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (name, line) in LINES {
            assert!(listed(name), "{name} is both listed and left out");
            assert_ne!(*line, OTHER);
            for word in [
                "sanction",
                "claim",
                "instance",
                "revision",
                "operation",
                "node",
            ] {
                assert!(!line.contains(word), "{name} says {word}");
            }
            assert!(!line.ends_with('.') && line.starts_with(char::is_lowercase));
        }
        assert_eq!(action("someday.new"), "changed something else");
        assert_eq!(
            action("sanction.issue"),
            "kicked, muted, banned or warned a player"
        );
        assert!(!listed("auth.login"));
    }
}
