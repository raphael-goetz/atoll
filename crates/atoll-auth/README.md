# Staff authentication

Run `atoll auth bootstrap` offline with exclusive access to the control data
directory. The default directory is `~/.atoll/control`. Use `--data-dir` to
select another installation. The default handle is `owner`. Override it with
`--handle` and set a staff-facing name with `--display-name`. Enter the secret
at the hidden prompt or supply one line through a protected stdin pipe. The
command returns only an account ID. Bootstrap is unavailable over the registry.
The initial owner assignment cannot be removed through ordinary management
operations.

Handles use 1–64 ASCII letters, digits, dots, underscores or hyphens and
compare case-insensitively. A password contains at least 12 characters and at
most 1024 UTF-8 bytes. Argon2id v19 uses 19 MiB, two passes, one lane, a random
16-byte salt and a 32-byte output. These settings bound memory per check and
avoid parallel lanes competing with the game runtime. The PHC string stores
the work factors. Derivation runs outside the write transaction. The login
commit checks the password revision and account state again. Install a
`SecondFactor` implementation before sharing the authenticator to require
additional proof.

### Passwords that somebody else made

`account.create`, `account.password.reset` and `account.enable` set a password
that its maker knows. It carries `password_expires_at` and signs its owner in
for seven days. Such a session holds only `auth.choose_password`,
`auth.password` and `auth.logout`, whatever the roles of the account are. No
role can carry these grants. The host refuses every other route to it as well,
and `Authenticator::must_choose_password` tells it why. A choice with
`account.password.change` lifts this for the same session.

The account also keeps `password_made_by`. Its maker could sign in with the
password, so until the person has replaced it, `role.assign` refuses a role
that the maker could not give, with `reason: "password_known"` in the details.
Give the person a new password yourself first.

- `account.password.change` needs the session itself and the old password.
  Tokens and agents cannot call it. It allows a burst of five attempts per
  account, apart from the login quota. It ends every other session of the
  account and gives this one a new secret, which it returns once. A copy of the
  old one is refused from then on.
- `account.password.reset` needs `auth.admin` and every right that the other
  person holds, like `role.assign`. Nobody can reset their own password with
  it, and nobody the one of the first owner. It ends all sessions of the
  account at once. Tokens keep working, and the plan names them in
  `active_tokens`.
- `account.enable` has the same rule for a disabled account. Sessions and
  tokens from before stay ended.
- `atoll auth reset-password <name>` replaces a password on the machine, while
  the control process is stopped. This password is not temporary.

The last three also unlink the character that acts for the account in the game.
The person can link one again.

The plan and the receipt never hold the password. When the answer to a reset is
lost, apply the same plan again to get the first receipt. After a restart of the
control process, make a new plan. When the answer to an own change is lost, the
session is over. Sign in with the new password.

## Control host

1. Open one `atoll_store::Store` and share one `Authenticator::new(store)`
   across connections. Clone the authenticator to share quotas. Use
   `atoll_auth::registry()` or `atoll_auth::register(&mut registry)`.
2. For login, call `auth.anonymous(source)` with a transport-derived source
   key. Never trust a client-supplied forwarding header. That context can only
   call `auth.login`. Login allows a burst of five attempts per canonical handle
   and twenty per source, with continuous refill over one minute. Login
   previews have independent buckets with the same limits.
3. For each request, call `auth.authenticate(value, audience, scope)` on a
   blocking worker. Pass the raw credential after stripping transport framing.
   Select the expected audience from the authenticated channel. Resolve the
   actual target scope before dispatch and enforce that same boundary in the
   domain handler. A network, group and content namespace are distinct exact
   scopes. Omit the scope for global staff administration.
4. Use `auth.context(principal)` to install the operation services and audit
   sink. Check `Principal::allows` again for each stream delivery and replay.
   A principal may lose grants immediately. Authenticate again to acquire new
   grants. Login, listing and token operations are defined in
   `crates/atoll-ops/src/auth.rs`.
5. Use dry-run, plan and explicit apply for changes. For a protected plan,
   show the exact effects from the trusted plan to the staff reviewer. Only
   after confirmation, attach `ctx.with_approval(&plan, &reviewer)` to the apply
   request. Never accept a reviewer identity or consent flag from an agent.
   Both parties need the operation grant in the same scope. Destructive and
   production actions also require the reviewer's `ops.production` grant.
   The commit rechecks live authority, plan identity, digest and expiry.

## Credential lifecycle

On the command line, use `atoll auth login`, `atoll auth status` and
`atoll auth logout`. The session is kept in `~/.atoll/sessions.json` with
owner-only permissions; `ATOLL_SESSION` overrides it.

Staff sessions expire after 30 minutes idle or 12 hours total. Successful
authentication slides the idle deadline. Use `rotate_session` to atomically
replace a session secret and invalidate old principals. Use `auth.logout` to
revoke the current session. Protect browser session transport and validate
origin at the HTTP boundary.

Staff may create API, agent, node or server credentials with an explicit
expiry and a subset of their own grants. A scoped grant cannot be delegated
globally. Staff-only identity, audit and production approval capabilities
cannot be delegated. A machine credential cannot mint another credential.
The token inventory and revocation operations apply to the caller's own
delegations. From an installation-wide staff session, find the active
delegation with `token.list` and confirm `token.rotate` with its `token_id`.
This keeps the ID, grants, scope and expiry. Update the consumer immediately.
The old bearer and principals authenticated with it lose access at commit.
Rotation checks that the issuer can still delegate every grant.

Credential secrets contain 32 random bytes. The store holds separate BLAKE3
lookup and verification hashes. Verification uses a constant-time equality
check. Login and token issuance return the secret once. An exact apply retry
returns a conflict because receipts omit bearer values. If the rotation
response is lost, plan and confirm another `token.rotate` for the same
active ID. Revoking it and issuing a new ID would break a registered
node's binding. Password-bearing plan fingerprints use a random in-memory
key, so a process restart requires a new
plan. No passwords, bearer values or second-factor proofs belong in logs,
diagnostics, audit payloads or command arguments.

The append-only audit log stores opaque IDs, operation, scope, outcome, time,
request ID and allowlisted metadata. Successful writes share the domain
transaction with audit, receipt and outbox. Privileged reads and denials are
recorded separately. `audit.query` requires `audit.read`. Follow its cursor
with unchanged filters even if a bounded scan returns an empty page.

See `docs/adr/0005-operation-registry.md`,
`docs/adr/0011-ai-clients.md` and
`docs/adr/0013-security-and-privacy.md`.
