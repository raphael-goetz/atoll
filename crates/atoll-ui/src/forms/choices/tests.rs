use super::*;

#[test]
fn tag_rules_trim_and_validate_whole_batches_before_commit() {
    let tags = ["harbor".to_owned()];
    let append = |text| {
        append_tags(&tags, text, Some(3), |tag| {
            tag.contains('/').then(|| "No slashes.".into())
        })
    };
    assert_eq!(append(" day , Night ").unwrap(), ["harbor", "day", "Night"]);
    for invalid in ["  ", "harBOR", "a, A", "a,,b", "a,b,c"] {
        assert!(append(invalid).is_err(), "{invalid}");
    }
    assert_eq!(append("ok, /").unwrap_err(), "No slashes.");
    assert!(append_tags(&[], "test", Some(0), |_| None).is_err());
    assert_eq!(tags, ["harbor"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn tokens_and_options_have_names_descriptions_and_selection_states() {
    let html = crate::forms::render(|| {
        let mut locked = Choice::new("build", "Build");
        locked.disabled = true;
        rsx! {
            TagInput {
                id: "tags", label: "Tags", hint: "Press Enter", error: "Try a shorter tag.",
                value: vec!["harbor".into()], max_tags: 3, size: ControlSize::Small,
                on_change: |_| {},
            }
            MultiSelect {
                id: "groups", label: "Groups", hint: "Pick at least one.", required: true,
                options: vec![locked, Choice::new("games","Arcade"), Choice::new("home","Lobby")],
                value: vec!["home".into()], on_change: |_| {},
            }
        }
    });
    for contract in [
        r#"for="tags""#,
        r#"aria-label="Remove harbor""#,
        r#"data-size="sm""#,
        r#"aria-describedby="tags-hint tags-error tags-unit""#,
        r#"aria-invalid="true""#,
        r#"aria-controls="groups-options""#,
        r#"aria-label="Remove Lobby""#,
        r#"aria-describedby="groups-hint groups-unit""#,
        r#"aria-labelledby="groups-label""#,
        r#"aria-multiselectable="true""#,
        r#"aria-required="true""#,
        r#"role="listbox""#,
        r#"class="ui-form-tick""#,
        r#"class="ui-form-listbox""#,
    ] {
        assert!(html.contains(contract), "missing {contract} in {html}");
    }
    let option = |id: &str| {
        html.split('<')
            .find(|tag| tag.contains(&format!("id=\"groups-option-{id}\"")))
            .unwrap()
    };
    assert!(option("build").contains(r#"aria-disabled="true""#));
    assert!(!option("build").contains("tabindex"));
    assert!(option("games").contains(r#"aria-selected="false""#));
    assert!(option("home").contains(r#"aria-selected="true""#));
    assert!(option("home").contains(r#"tabindex="0""#));
    assert_eq!(html.matches(r#"role="option""#).count(), 3);
}
