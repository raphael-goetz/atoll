# Moderation team

This guide sets up moderators on an installation started with `atoll up`.
Every step is a registry operation, so the CLI, REST, MCP and Studio offer
the same steps. The rules are in
[Reports and cases](../architecture/cases.md#staff-directory).

## Add a moderator

1. As the owner, create the account: `account.create` with a handle,
   display name and password.
2. Assign the built-in `moderator` role in the network:
   `role.assign {account_id, scope: {"network": "<id>"}, role: "moderator"}`.

That is all. The moderator now acts with the role default limits: rank 1,
timed sanctions of at most 30 days, every kind, the whole network. Permanent
sanctions additionally need `moderation.permanent`, which only the owner
role holds.

The built-in role `integration.discord` is not for the team. It belongs to the
account that issues the API token of your Discord integration. Moderators and
supporters cannot confirm Discord links;
[who may confirm a link](../architecture/moderation-integrations.md#who-may-confirm-a-link)
explains why and how to set the integration up.

## Handle a player

1. Find the player reference: `player.lookup {name}`.
2. Open a case: `moderation.case.open {subject, reason, evidence: [...]}`.
   Evidence entries are references such as message IDs or screenshot links.
   A player's own report (`/report` in game) also opens a case.
3. Issue the sanction against that case: `sanction.issue` with `case_id`,
   `subject`, the subject's current revision (`sanction.list`), kind, scope
   and times. Staff confirm the plan before it applies.

## Support conversations

Moderators read, assign and escalate [support conversations](support.md). To
answer players as well, they need the role `supporter` in addition.

## When a moderator leaves

Remove their role (`role.assign` with `remove: true`). Another moderator can
then claim their cases with `moderation.case.claim` and decide the appeals.
To move a case while its moderator is still on the team, an account with
`moderation.staff` runs `moderation.case.reassign {id, expected_revision,
assignee}`; without `assignee` the case goes back to the open cases.

## Reverse a decision

Whoever took part in a decision cannot revoke or reduce it. A second
moderator runs `sanction.revoke` or `sanction.reduce`, or confirms the first
moderator's plan with `plan.approve`.

## Narrow or widen a moderator

Accounts with `moderation.staff` (the owner and `admin` roles) manage the
staff directory, in Studio on the Support page or with operations:

- `moderation.staff.list` shows explicit entries and the limits that apply
  without one.
- `moderation.staff.set {account_id, limits: {rank, max_duration_secs,
  scopes, address_ranges, kinds}}` creates or replaces an entry. Ranks run
  from 1 to 999. Ranks do not protect a moderator's own player yet, see
  [Known limit](#known-limit).
- `moderation.staff.remove {account_id}` returns the account to the role
  default. To end moderation entirely, remove the role: repeat
  `role.assign` with `remove: true`.

Nobody changes their own entry or grants more than they hold. The one
exception is `address_ranges`: nobody has it by default, managers included,
and a manager can grant it to someone else without holding it. A network with
a single manager therefore needs a second one to give that manager the right.

## Appeals

A sanctioned player files an appeal in game with `/appeal`. The operations
also accept one from a linked player session on the web, but no route creates
such a session yet, so nobody can use that way and a banned player cannot
appeal. A moderator who did not take part in the sanction claims the
appeal's case and runs `moderation.appeal.decide`.

## Known limit

Atoll does not know which player belongs to which moderator. Nothing records
that link today, so these two protections do not work yet:

- A moderator can lift or shorten a sanction on their own player, and can
  decide the appeal of their own player. Atoll only refuses whoever took part
  in the original sanction.
- A moderator can sanction the player of another moderator, whatever the
  ranks are.

Until then, agree in the team that nobody handles their own player, and check
the audit log. It names who issued, lifted and decided.
