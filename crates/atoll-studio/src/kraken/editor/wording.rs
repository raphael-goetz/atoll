//! The words that a type brings for its own form. A part writes them in the
//! JSON Schema of its type: `title` at a field or at one shape of a choice,
//! `x-atoll-names` for the values of a list, `x-atoll-order` for the fields of
//! an object and `x-atoll-row` for those that players read in a list. A type
//! without them reads as before.
use serde_json::Value;

use super::fields::{resolve, tag};

/// What the type itself calls this field.
pub(super) fn title(root: &Value, node: &Value) -> Option<String> {
    let known = |node: &Value| node["title"].as_str().map(str::to_owned);
    known(node).or_else(|| known(resolve(root, node, &Value::Null).0))
}

/// The question above the shapes of a choice.
pub(super) fn question(branches: &[Value]) -> Option<&str> {
    let mut shapes = branches.iter();
    shapes.find_map(|own| own["properties"]["kind"]["title"].as_str())
}

/// What one shape of a choice is called.
pub(super) fn shape(branch: &Value) -> Option<&str> {
    branch["title"].as_str()
}

/// The shape that this row has, for the heading above it.
pub(super) fn of_row(root: &Value, node: &Value, row: &Value) -> Option<String> {
    let branches = resolve(root, node, row).1?;
    let own = branches.iter().find(|own| tag(own) == row["kind"].as_str());
    shape(own?).map(str::to_owned)
}

/// The word for a value of a list.
pub(super) fn value(node: &Value, value: &Value) -> Option<String> {
    let name = node["x-atoll-names"].get(value.as_str()?)?;
    name.as_str().map(str::to_owned)
}

/// Where a field stands in the order of the type. A type that gives none
/// leaves the order to the editor.
pub(super) fn place(node: &Value, name: &str) -> Option<usize> {
    let order = node["x-atoll-order"].as_array()?;
    let known = order.iter().position(|own| own == name);
    Some(known.unwrap_or(order.len()))
}

/// The name and the lines that players read of an entry in their list.
pub(super) fn row(root: &Value, entry: &Value) -> Option<(String, Vec<String>)> {
    let fields = root["x-atoll-row"].as_array()?.iter();
    let mut texts = fields.filter_map(|field| {
        let name = field.as_str()?;
        let own = value(&root["properties"][name], &entry[name]);
        let text = own.or_else(|| entry[name].as_str().map(str::to_owned))?;
        (!text.trim().is_empty()).then_some(text)
    });
    Some((texts.next()?, texts.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_type_names_its_fields_its_shapes_and_its_values() {
        let quest: Value =
            serde_json::from_str(include_str!("../../../../../parts/quests/types/quest.json"))
                .unwrap();
        let root = &quest["json_schema"];
        let fields = &root["properties"];
        assert_eq!(title(root, &fields["title"]).unwrap(), "Name");
        let steps = &fields["steps"]["items"];
        let (first, branches) = resolve(root, steps, &Value::Null);
        assert_eq!(question(branches.unwrap()), Some("What to do"));
        assert_eq!(shape(&branches.unwrap()[2]), Some("Talk to somebody"));
        // The word of a field that several shapes share stands in one place.
        let goal = &first["properties"]["goal"];
        assert_eq!(title(root, goal).unwrap(), "How many rounds");
        let step = json!({"kind":"visit", "place":"", "goal":1});
        assert_eq!(of_row(root, steps, &step).unwrap(), "Find a place");
        assert_eq!(value(&fields["often"], &json!("day")).unwrap(), "Every day");
        assert!(value(&fields["often"], &json!("year")).is_none());
        assert_eq!(place(root, "title"), Some(0));
        assert!(place(root, "reward") < place(root, "unknown"));
        assert!(place(&json!({}), "title").is_none());
    }

    #[test]
    fn an_entry_is_shown_as_players_read_it() {
        let root = json!({"x-atoll-row": ["title", "text", "often"], "properties": {
            "often": {"enum": ["day"], "x-atoll-names": {"day": "Every day"}}}});
        let gift = json!({"title": "A gift", "text": " ", "often": "day", "size": "large"});
        let lines = vec!["Every day".to_owned()];
        assert_eq!(row(&root, &gift), Some(("A gift".to_owned(), lines)));
        assert_eq!(row(&root, &json!({})), None);
        assert_eq!(row(&json!({}), &gift), None);
    }
}
