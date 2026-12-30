//! Map only explicitly styled font runs. Identical private characters in
//! different fonts can name unrelated pictures. Never rewrite player input.
use atoll_wire::bedrock::world::resources::Registry;
use pumpkin_util::text::{TextComponent, TextComponentBase, TextContent};

pub(super) fn mapped(registry: &Registry, source: &TextComponent) -> Option<TextComponent> {
    fn has_font(run: &TextComponentBase) -> bool {
        run.style.font.is_some()
            || run.extra.iter().any(has_font)
            || matches!(&*run.content, TextContent::Translate { with, .. } if with.iter().any(has_font))
    }
    if !has_font(&source.0) {
        return None;
    }
    let mut result = source.clone();
    map_run(registry, &mut result.0, None);
    Some(result)
}

fn map_run(registry: &Registry, run: &mut TextComponentBase, inherited: Option<&str>) {
    let own = run.style.font.take();
    let font = own.as_deref().or(inherited);
    match &mut *run.content {
        TextContent::Text { text } => {
            if let Some(name) = font {
                let pictures = registry.pictures(name);
                if name == atoll_content::SPACE_FONT {
                    *text = "".into();
                } else if name != "minecraft:default" {
                    *text = text
                        .chars()
                        .filter_map(|ch| {
                            pictures
                                .and_then(|table| table.get(&ch).copied())
                                .or_else(|| {
                                    (!('\u{e000}'..='\u{f8ff}').contains(&ch)).then_some(ch)
                                })
                        })
                        .collect::<String>()
                        .into();
                }
            }
        }
        TextContent::Translate { with, .. } => {
            for arg in with {
                map_run(registry, arg, font);
            }
        }
        _ => {}
    }
    for child in &mut run.extra {
        map_run(registry, child, font);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn font_and_shift_resolve_the_same_picture_without_rewriting_chat()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = json!({
            "entries":{}, "items":{}, "blocks":{}, "entities":{},
            "fonts":{"demo:one":{"\u{e000}":"\u{e101}"},"cnt_1":{"\u{e000}":"\u{e101}"},
                "demo:two":{"\u{e000}":"\u{e201}"}}
        });
        let table = Registry::decode(&serde_json::to_vec(&data)?)?;
        let source = serde_json::from_value(json!({"text":"\u{e000}","extra":[
            {"font":"demo:one","text":"\u{e000}"},
            {"font":"atoll:space","text":"\u{e001}"},
            {"font":"atoll:shift/cnt_1/-3","text":"\u{e000}"},
            {"font":"demo:two","text":"","extra":[{"text":"\u{e000}"}]}
        ]}))?;
        let line = mapped(&table, &source).ok_or("no mapping")?;
        assert_eq!(line.get_text(), "\u{e000}\u{e101}\u{e101}\u{e201}");
        assert!(mapped(&table, &TextComponent::text("plain")).is_none());
        Ok(())
    }
}
