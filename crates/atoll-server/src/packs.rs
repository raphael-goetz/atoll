//! Viewer-specific presentation at a server tick boundary.

use std::sync::Arc;

use atoll_content::{ItemRegistry, ItemStack, ItemView};
use atoll_pumpkin::{PackGate, TickContext};
use atoll_types::{PlayerId, ReleaseId};

/// Keep one cursor per viewer. The proxy owns activation and rollback.
/// The server only renders the matching, locally verified registry.
pub struct ViewerPacks {
    player: PlayerId,
    visible: Option<Arc<PackGate>>,
}

impl ViewerPacks {
    /// Begin with all pack-dependent content withheld.
    pub fn new(player: PlayerId) -> Self {
        Self {
            player,
            visible: None,
        }
    }

    /// Sample before rendering. On change, rebuild the viewer's representations
    /// from [Self::visible] or withdraw them if it returns `None`.
    #[must_use]
    pub fn refresh(&mut self, tick: &TickContext<'_>, local_release: ReleaseId) -> bool {
        self.observe(tick.pack_gate(self.player), local_release)
    }

    fn observe(&mut self, gate: Option<Arc<PackGate>>, local_release: ReleaseId) -> bool {
        let next = gate.filter(|gate| gate.active() == Some(local_release));
        let changed = match (&self.visible, &next) {
            (Some(old), Some(new)) => old.session != new.session || old.revision != new.revision,
            (None, None) => false,
            _ => true,
        };
        self.visible = next;
        changed
    }

    /// The active release and its usable layers at the last refresh.
    pub fn visible(&self) -> Option<&PackGate> {
        self.visible.as_deref()
    }

    /// Render a validated stack from the same local registry as [Self::refresh].
    /// An unavailable optional base selects its vanilla material and plain label.
    /// The stored stack, logical identity and actions stay unchanged.
    pub fn item_view<'a>(&self, registry: &'a ItemRegistry, stack: &'a ItemStack) -> ItemView<'a> {
        match self.visible() {
            Some(gate) => registry.view(stack, gate.base_usable(gate.release)),
            None => ItemView::Hidden,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use atoll_content::{ContentId, ContentSet};
    use atoll_wire::pack_gate::Layer;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn optional_base_refreshes_without_mutating_the_logical_item() -> anyhow::Result<()> {
        let id = ContentId::generate();
        let hash = "a".repeat(64);
        let content: ContentSet = serde_json::from_value(json!({
            "assets": {"test:models/key.json": hash},
            "entries": [{
                "id": id, "key": "test:key", "schema_version": 1,
                "definition": {"kind":"item", "data":{
                    "display_name": [{"text": "Key"}],
                    "model": {"path":"test:models/key.json", "hash":hash},
                    "material":"minecraft:paper",
                    "fallback":{"material":"minecraft:gold_nugget", "label":"Vault key"}
                }}
            }]
        }))?;
        let registry =
            ItemRegistry::compile(&content, &BTreeMap::from([(id, "test:key".parse()?)]))
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let stack = registry.stack(id, 2, "en")?;
        let player = PlayerId(Uuid::from_u128(1));
        let mut viewer = ViewerPacks::new(player);
        let release = ReleaseId::generate();
        let mut gate = PackGate {
            session: Uuid::from_u128(2),
            revision: 1,
            release,
            ready: true,
            layers: vec![Layer {
                name: "base".into(),
                uuid: Uuid::from_u128(3),
                required: false,
                usable: false,
            }],
        };
        assert!(!viewer.observe(Some(Arc::new(gate.clone())), ReleaseId::generate()));
        assert_eq!(viewer.item_view(&registry, &stack), ItemView::Hidden);
        assert!(viewer.observe(Some(Arc::new(gate.clone())), release));
        let ItemView::Vanilla(item, 2) = viewer.item_view(&registry, &stack) else {
            anyhow::bail!("missing vanilla presentation");
        };
        assert_eq!(item.label, "Vault key");
        assert_eq!(item.material.as_str(), "minecraft:gold_nugget");
        gate.revision += 1;
        gate.layers[0].usable = true;
        assert!(viewer.observe(Some(Arc::new(gate.clone())), release));
        assert_eq!(
            viewer.item_view(&registry, &stack),
            ItemView::Packed(&stack)
        );
        assert!(!viewer.observe(Some(Arc::new(gate.clone())), release));
        gate.revision += 1;
        gate.ready = false;
        gate.layers[0].usable = false;
        assert!(viewer.observe(Some(Arc::new(gate)), release));
        assert_eq!(viewer.item_view(&registry, &stack), ItemView::Hidden);
        assert!(!viewer.observe(None, release));
        assert_eq!(stack.custom_data.id, id);
        Ok(())
    }
}
