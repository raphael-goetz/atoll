# Add a content type

You'll add a kit tip to your copy of Studio and test that a server reads it after publication.

**You need** a [source checkout and Rust](first-change.md). Work in the repository root.
For the last step, set up a [menu that gives a kit](menu-buttons.md#give-a-kit) on a development network.

## Do you need a new type?

Kraken is the code behind Studio's **Content** page. Each saved thing is an *entry*.
Its *schema* defines the fields. Choose by what people need to edit together.

| What you want | Where to start |
| --- | --- |
| A setting that belongs to one kit, like its cooldown | Add a [field](#add-a-field-later) to [Kit](../../crates/atoll-kraken/src/builtin/equipment.rs). |
| A form for your network, with no server behavior | Use [Own types](../development/kraken-studio.md#define-an-own-type) in Studio. |
| A reminder you can publish once for all menu kits and pause independently | Add a built-in type. Follow the steps below. |

When a menu gives a kit, the player gets the items and a reminder. The tip links to
a **Text** entry by permanent ID, so a rename keeps the link. [atoll-content](../../crates/atoll-content/src/rich_text/mod.rs) already renders the words.

A *release* records the exact revisions for one destination, such as Development (`dev`).

| Step | Crate and type |
| --- | --- |
| Save a draft | [atoll-kraken · Draft](../../crates/atoll-kraken/src/draft.rs) tracks edits. Saving leaves players on the previous release. |
| Check | [atoll-kraken · Schema](../../crates/atoll-kraken/src/schema.rs) checks the fields. [Dependency](../../crates/atoll-kraken/src/model.rs) records each link for review. |
| Publish | [atoll-kraken · Kraken::publish](../../crates/atoll-kraken/src/publish.rs) commits the reviewed [ReleaseManifest](../../crates/atoll-kraken/src/release.rs). |
| Deliver | [atoll-ops · follow_content](../../crates/atoll-ops/src/follow.rs) moves a server group to the release. [atoll-node · Provisioned](../../crates/atoll-node/src/content.rs) checks the local copy on the machine that runs the server. |
| Play | [atoll-server · Active](../../crates/atoll-server/src/content.rs) holds the `View` of that release. Read both the tip and its text from this view. |

## Define the tip

1. Beside `MESSAGE` in [atoll-kraken's builtin/mod.rs](../../crates/atoll-kraken/src/builtin/mod.rs),
   add the definition below. The short `ContentId` import only exists on native builds.
   ```rust
   /// A reminder after a menu gives a kit.
   pub const KIT_TIP: &str = "atoll.kit_tip";
   /// One shared tip for menu kits.
   #[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
   #[serde(deny_unknown_fields)]
   pub struct KitTip {
       /// Text without placeholders.
       pub message: atoll_types::ContentId,
   }
   ```
2. In `BindingCatalog::schemas`, after `let mut schemas`, add
   `schemas.push(definition::<KitTip>(KIT_TIP, "Kit tip"));`. Without it **Install built-in types** skips the tip.
3. In [validation.rs](../../crates/atoll-kraken/src/builtin/validation.rs), put `super::KIT_TIP => true,`
   in `supported` to enable checks and reserve the name. Above `GAME` in `local`, record the link.
   ```rust
   super::KIT_TIP => Ok(vec![Dependency {
       path: "/message".into(),
       id: decode::<super::KitTip>(payload)?.message,
       schema: super::MESSAGE.into(),
   }]),
   ```
4. In `resolved`, Kraken has checked the target's ID and type. Before `GAME` in `match id`,
   reject texts with placeholders like `<player>`. A kit tip supplies no values for them.
   ```rust
   super::KIT_TIP => {
       let tip = decode::<super::KitTip>(payload)?;
       let target = targets.get(&tip.message)
           .ok_or_else(|| Problem::new("/message", "Choose a text."))?;
       if !decode::<super::Message>(&target.payload)?.placeholders.is_empty() {
           return Err(Problem::new("/message", "Choose a text without placeholders."));
       }
       Ok(())
   }
   ```

**It worked if review points to `/message` for a text with placeholders.**

## Give Studio a picker and a preview

1. In `crates/atoll-studio/src/kraken/`, create `editor/kinds/kit_tip.rs` beside
   [item.rs](../../crates/atoll-studio/src/kraken/editor/kinds/item.rs). Follow its `Kind` pattern.
   `Fields` locks controls for readers. The picker loads the text into the `Faces` cache.
   ```rust
   use super::{Kind, Page, no_check, no_name};
   use crate::kraken::editor::{Fields, controls::{Faces, picker::EntryPicker, text}};
   use dioxus::prelude::*;
   pub(super) const KIND: Kind = Kind {
       schema: "atoll.kit_tip",
       page: |page| rsx! { Tip { page } },
       check: no_check, name: no_name,
       shown: &["/message"], more: &[], technical: &[],
   };
   #[component]
   fn Tip(page: Page) -> Element {
       let Page { form, payload, writable, .. } = page;
       let faces = use_context::<Faces>();
       let id = payload["message"].as_str().unwrap_or_default();
       let line = faces.0.read().get(id)
           .and_then(|f| f.payload["text"]["packaged"].as_str())
           .map(text::plain);
       rsx! {
           aside { class:"ce-preview-column", aria_label:"Default text",
               if let Some(line) = line { "{line}" }
               else { "No preview yet" }
           }
           Fields { writable,
               EntryPicker { form:form.clone(), path:"/message", family:"atoll.message",
                   label:"Text after a kit", hint:"Choose a text without placeholders." }
           }
       }
   }
   ```
2. In [editor/kinds.rs](../../crates/atoll-studio/src/kraken/editor/kinds.rs) declare `mod kit_tip;`,
   add `kit_tip::KIND,` to `KINDS` and include `"atoll.kit_tip"` in the `Glyph::Chat` arm of `glyph`.
   In `start_for`, add `"atoll.kit_tip" => Some(json!({"message":null})),` to the seed match.
   In `needs`, ask for the missing value before opening the editor.
   ```rust
   "atoll.kit_tip" => &[Need::Entry {
       family: "atoll.message", path: "/message",
       label: "Text after a kit", new: false,
   }],
   ```
3. In [editor/references.rs](../../crates/atoll-studio/src/kraken/editor/references.rs) put
   `("atoll.kit_tip", "/message", "atoll.message"),` in `TABLE` so the picker can list texts.
   In `the_host_expects_the_same_families`, before `for action in &actions`, add a valid sample.
   ```rust
   let message = entry("atoll.message", json!({
       "locales":locales, "placeholders":{}, "text":text
   }));
   samples.insert("atoll.kit_tip", vec![json!({"message":message})]);
   ```
4. Add each row beside the kit or text.

   | File and function or table | Add |
   | --- | --- |
   | [names.rs](../../crates/atoll-studio/src/kraken/names.rs) · `KINDS` | `("atoll.kit_tip", "kit tip", "Kit tips"),` |
   | [explorer/create.rs](../../crates/atoll-studio/src/kraken/explorer/create.rs) · `about` | `"atoll.kit_tip" => "A reminder after a menu gives a kit",` |
   | [explorer.rs](../../crates/atoll-studio/src/kraken/explorer.rs) · `group` | `"atoll.kit_tip" => 1,` for **Items and kits** |
   | [editor/designer.rs](../../crates/atoll-studio/src/kraken/editor/designer.rs) · `reserved` | Include `"atoll.kit_tip"` in the pattern. |
   | [editor/refusal.rs](../../crates/atoll-studio/src/kraken/editor/refusal.rs) · `WORDS` | `("without placeholders", "Choose a text with no values to insert."),` |

**It worked if New → More kinds offers Kit tip with a chat icon.**

## Read the published tip

1. After the kit in `Compiler::register_builtins` in [builtin/client.rs](../../crates/atoll-kraken/src/builtin/client.rs),
   add `self.register::<super::KitTip>(super::KIT_TIP, VERSION, Boundary::Live)?;`.
   The [server grant](../../crates/atoll-ops/src/follow.rs) leaves out types this compiler doesn't know.
2. In `impl View`, pick the lowest ID and request English with the text's normal fallback.
   ```rust
   /// First active kit tip in ID order.
   pub fn kit_tip(&self) -> Result<Option<String>> {
       self.iter::<super::KitTip>()
           .min_by_key(|(id, _)| *id)
           .map(|(_, tip)| self.message(tip.message, "en", &Values::new()).map(|m| m.plain))
           .transpose()
   }
   ```
3. In [menus.rs](../../crates/atoll-server/src/menus.rs), add `kit_tip: Option<String>,` to `Content`
   and `kit_tip: view.kit_tip()?,` to its initializer in `definitions`. At the end of `give`, send
   plain text only on success. Keep the existing `atoll:menu.kit` permission check.
   ```rust
   menus.tell(player, "You received the kit.");
   if let Some(tip) = &state.content.kit_tip {
       menus.tell(player, tip);
   }
   ```

**It worked if a successful click shows both lines and a full inventory shows only the error.**
Leave the tip out of `in_pack`. Only the kit's items need a resource pack here.

## Add a field later

1. To let authors pause a tip, add `#[serde(default)] pub paused: bool,` after `message` in `KitTip`.
   Old tips default to `false`. In `kit_tip`, insert `.filter(|(_, tip)| !tip.paused)` before `.min_by_key`.
2. Beside `KIT_TIP` add `pub const KIT_TIP_VERSION: u32 = 2;`. Give the field and constant
   `///` comments. Replace the tip's `schemas.push` line in `BindingCatalog::schemas`.
   ```rust
   let mut tip = definition::<KitTip>(KIT_TIP, "Kit tip");
   tip.version = KIT_TIP_VERSION;
   tip.migrations.insert(VERSION, "unchanged".into());
   schemas.push(tip);
   ```
   A migration names an allowed upgrade. It runs no conversion. Supply the new data and
   `version` in [kraken.draft.patch](../development/kraken-operations.md#access-and-setup).
   If you reuse version 1, the installer lists the type under `differing` and keeps the old schema.
3. Add `super::KIT_TIP => super::KIT_TIP_VERSION,` in `newest` in `validation.rs`.
   Replace the single registration in `client.rs`. A missing version gives `unsupported runtime schema`.
   ```rust
   for version in VERSION..=super::KIT_TIP_VERSION {
       self.register::<super::KitTip>(super::KIT_TIP, version, Boundary::Live)?;
   }
   ```
   In [activation](../../crates/atoll-kraken/src/operations/diff.rs), put `(builtin::KIT_TIP, builtin::VERSION..=builtin::KIT_TIP_VERSION) |` before the `MENU` pattern.
   `Live` lets the client switch between ticks. [Rollout](../../crates/atoll-control/src/rollout/reload.rs)
   still replaces the server when a tip changes. The new type has no live rollout rule.
4. In `kit_tip.rs`, import `YesNo` from `controls`, add `"/paused"` to `shown` and
   add `YesNo { form, path:"/paused", label:"Pause this tip" }` after `EntryPicker`.
   Start the preview with `if payload["paused"] == true { "Tip paused" }`
   and change the next `if let` to `else if let`.

**It worked if new tips have a switch and saved version 1 tips still open.**
Missing a field in the installed schema makes `fitting` fall back to the generic form.

## Test the change

1. In [gameplay.rs](../../crates/atoll-kraken/tests/all/gameplay.rs), add
   `atoll_kraken::builtin::KIT_TIP,` after `SERVER_LIST` in `expected` and
   count one more installation event (`before + 15`). In [Studio's route test](../../crates/atoll-studio/src/kraken/tests.rs)
   `author_review_publish_and_promote_a_pinned_message`, both counts rise from 23 to 24.
2. In [builtin.rs](../../crates/atoll-kraken/tests/all/builtin.rs), try a valid text, then `message()` with placeholders.
   ```rust
   #[test]
   fn kit_tip_keeps_old_entries() -> TestResult {
       use atoll_kraken::{DraftEdit, Schema, builtin::{KIT_TIP, KitTip}};
       let dir = tempfile::tempdir()?;
       let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
       #[derive(serde::Serialize, schemars::JsonSchema)]
       #[serde(deny_unknown_fields)]
       struct OldTip { message: atoll_types::ContentId }
       cms.register_schema(Schema::new(KIT_TIP, 1, schemars::schema_for!(OldTip).into()))?;
       cms.register_builtins(&BindingCatalog::default())?;
       let line = json!({"locales":locales(),"placeholders":{},"text":text("Run!", "Los!")});
       let msg = cms.create("hub:run".parse()?, MESSAGE, 1, line)?;
       let tip = cms.create("hub:tip".parse()?, KIT_TIP, 1, json!({"message":msg.id}))?;
       assert!(!serde_json::from_value::<KitTip>(tip.payload.clone())?.paused);
       let next = cms.update(tip.id, 1, 2, json!({"message":msg.id,"paused":true}))?;
       assert_eq!(cms.get(tip.id, Some(1))?, Some(tip));
       assert!(serde_json::from_value::<KitTip>(next.payload.clone())?.paused);
       let bad = cms.update(msg.id, 1, 1, message())?;
       let draft = cms.create_draft("dev", "Tip", atoll_types::AccountId::generate())?;
       let edits = [DraftEdit::Pin(next.reference()), DraftEdit::Pin(bad.reference())];
       let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
       let error = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
       assert_eq!(error.details["path"], "/message");
       Ok(())
   }
   ```
3. In [follow.rs](../../crates/atoll-ops/src/follow.rs), find `everything`.
   In its `version` match add `atoll_kraken::builtin::KIT_TIP => atoll_kraken::builtin::KIT_TIP_VERSION,`.
   After `let message = add(...);` add `add(atoll_kraken::builtin::KIT_TIP, json!({"message":message}));`.
   In `one_entry_of_every_schema_is_provisioned_and_compiles` after the
   `view.release()` assertion, add `assert_eq!(view.kit_tip().unwrap().as_deref(), Some("Welcome"));`.
4. Run the focused tests.
   ```sh
   cargo test --locked -p atoll-content -p atoll-kraken --test all -- rich_text:: kit_tip_keeps_old_entries only_explicit_schema_upgrades upgrade_preserves_all_existing
   cargo test --locked -p atoll-ops --lib one_entry_of_every_schema_is_provisioned_and_compiles
   cargo test --locked -p atoll-studio -- kraken::editor::kinds:: kraken::editor::references::
   ```

**It worked if the server view reads “Welcome” after reopening the cache.**
`no_field_of_a_built_in_kind_is_lost` catches a missing switch path.
`the_table_names_every_reference_of_every_built_in_kind_and_no_other` catches a missing picker path.
`only_explicit_schema_upgrades_preserve_both_generations` guards the migration rule.

## See it

1. [Rebuild and run from source](first-change.md). An **Owner** has all the [staff permissions](../development/kraken-operations.md#access-and-setup)
   you need, including `content.read`, `cms.write` to edit, `cms.review` to install and `content.publish` to publish.
2. Under **Content → New → More kinds**, make a **Text** saying “Try the compass.”
3. Make a **Kit tip**, choose that text, then [publish to Development](publish-content.md#publish-it).
   Check **Servers using this version** before clicking the kit button.

**It worked if you see “Try the compass.” after “You received the kit.”**
