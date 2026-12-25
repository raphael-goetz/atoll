# Kraken in Studio

Build [Studio](../api/README.md#open-studio), sign in, choose a network and
open **Kraken CMS**. The browser uses its existing staff session and the
[operation registry](kraken-operations.md). The host serves the workflow at
`/operations/kraken`. Links identify a network, environment, screen and
resource handles. Entry text, review comments and sample bindings stay out of
the URL. Opening a link to a draft under the wrong environment fails before
the editor loads.

## Find and author content

The explorer combines the selected environment’s active manifest with its
unpublished changes. Schema definitions are network-wide. Search by schema,
key, content ID, draft name or referenced key or ID. Combine type, status and
author filters. Promoted pins keep the author of the exact published edit
when its draft is retained. In the tree use Up and Down to move, Home and End to jump,
Left and Right to fold or enter a group, and Enter to open the selection.

The network of `atoll up` has every built-in type. In another network a
reviewer chooses **Install built-in types** once.
For a custom type, open **Schema designer** and enter a schema ID such as
`game.quest`. To evolve a family, select its latest version in the explorer
and choose **Evolve schema**.

1. Add fields, choose their types and mark any required values. Select
   **Check compatibility**. Kraken checks every live authoring head in this
   family. Expand **Schema definition** to inspect or copy the generated JSON.
2. Resolve any issues and check again. Each issue identifies the entry
   and field when available. **Go to field** jumps to the relevant control.
   Any change to the checked definition requires a fresh check.
3. With a staff session and both `content.read` and `cms.review`, choose
   **Register version**. The server repeats validation during the write.
   Studio returns to the refreshed explorer with the family selected.
   Registration is network-wide and immutable. Existing entries and deployed
   releases retain their original versions. To correct a definition, register
   another version. Built-in families use their own installers.

Select a schema version and choose **Create entry**. Use a lowercase
namespaced key such as `hub:arrival`. Save to a new draft or select an
existing editable draft. The server verifies ownership on each write.
Opening a published entry starts from the latest network authoring head,
which can be newer than the deployed pin. Saving a draft leaves all
deployments unchanged.

After the first explicit save, valid edits to an unsubmitted entry autosave
after 800 ms of inactivity. Reopening a submitted revision clears its votes.
Conflicts compare the original, current and proposed fields. Studio combines
independent object edits and lists with stable string IDs, then asks for
a choice on conflicting values, deletions or ambiguous ordering. Review the
result before saving. A changed authoring parent requires a fresh draft.
**History** can stage an earlier payload as a forward revision.

## Review and publish

1. Open **Compare and review** or choose a proposal in **Review**. Compare
   with the parent or choose a different retained baseline. With no parent,
   inspect the initial changes and saved previews. Select two retained
   releases in the review queue to compare deployed versions directly.
2. Check both rendered languages and adjust sample bindings. Inspect the
   target profile, review policy, known consumers and recovery option.
   Consumer rows show observed assignments for the environment. They do
   not predict which fields a future grant will expose.
3. For delegated work, read the source, assumptions and questions. A staff
   session cannot edit as the agent. Make a personal copy to revise the
   proposal. Studio stages referenced additions first and remaps their
   typed references to the new identities. Check the copy before submitting.
   The original discussion and votes stay with the original proposal.
4. Run checks, request review, discuss or vote on the exact candidate.
   An approved draft becomes available in **Releases**. Inspect the network,
   destination, pins, affected entries and plan expiry before confirming.
5. Promote a retained release to staging or production. The preview compares
   the source and destination runtime target, capabilities and review policy.
   Kraken has no per-field environment override layer. Promotion submits a
   locked destination draft with the same snapshot digest. Review it and
   publish separately under the destination policy.
   Under **Releases** → **Change review policy** a publisher sets how many
   approvals the environment needs. The environment list shows every
   environment of the network, including those from `environment.create`.
6. Monitor desired, downloaded, staged and active generations and any last
   rejection in **Consumer delivery**. A missing acknowledgement stays
   unknown. Pause and resume updates while inspecting a row. For canaries,
   schedule the guard before publication. For recovery, review a complete
   or partial forward restore. See [history and recovery](kraken-history.md).

The designer test in `crates/atoll-studio/src/kraken/tests/designer.rs`
enters a custom schema, registers it through the mounted form, publishes an
entry and promotes its release. It checks the refusal of an incompatible
edit and registers a compatible version without changing the existing pin.
The route test in `crates/atoll-studio/src/kraken/tests.rs` opens the real
authenticated Studio routes against an in-process HTTP host. It checks a
two-locale message, a blocked review, approval, release, rejection evidence,
promotion and identical content pins in staging.
