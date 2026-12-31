//! Hold a real click in the queue while the permission changes.
use super::*;
use atoll_testkit::bedrock;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_current_grant_controls_both_a_chest_and_a_form() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (engine, address) = Engine::start_bedrock_test(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 4,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    })
    .await?;
    let (menus, mut clicks) = engine.install_menus();
    let mut java = Bot::connect(engine.local_addr(), BotOptions::named("Reader")).await?;
    let bed = bedrock::Bot::connect(address, bedrock::BotOptions::named("Visitor")).await?;
    bed.wait_until(|s| s.health > 0., WAIT).await?;
    let a = PlayerId(java.uuid());
    let b = PlayerId(bed.uuid());
    let outer = ContentId::generate();
    let inner = ContentId::generate();
    let item = ContentId::generate();
    let page = |label: &str, action: Json| {
        let text = json!({"translations": {}, "packaged": label});
        menu(json!([{"title": text, "rows": 1, "slots": [
            {"index": 0, "item": item, "label": text, "action": action}
        ]}]))
    };
    let mut active = state(only(BTreeMap::from([
        (
            outer,
            page("Outside", json!({"kind":"open_menu","menu":inner}))?,
        ),
        (inner, page("Inside", Json::Null)?),
    ])));
    for player in [a, b] {
        engine.set_player_permission(player.0, OPEN_PERMISSION, true);
        active.show(&menus, player, outer, 0, "en".into())?;
    }
    let mut window = menu_contents(&mut java).await?;
    let mut last = None;
    for allowed in [false, true] {
        assert_eq!(window.name(0), Some("Outside"));
        window = press(&mut java, window, 0).await?;
        bed.wait_until(
            |s| s.form.as_ref().is_some_and(|f| Some(f.id) != last),
            WAIT,
        )
        .await?;
        let form = bed.state().form.clone().context("missing outside form")?;
        assert!(
            form.content["title"]
                .as_str()
                .is_some_and(|s| s.contains("Outside"))
        );
        last = Some(form.id);
        bed.answer_form(form.id, Some(&json!(0))).await?;
        let mut pending = BTreeSet::from([a, b]);
        while !pending.is_empty() {
            let click = timeout(WAIT, clicks.recv()).await?.context("no choice")?;
            let player = click.player;
            assert!(pending.remove(&player));
            assert_eq!(click.kind, MenuEventKind::Action(0));
            engine.set_player_permission(player.0, OPEN_PERMISSION, allowed);
            let result = active.event(&menus, click);
            if allowed {
                result?;
                assert_eq!(active.open[&player].menu, inner);
            } else {
                let error = result.err().context("revoked choice succeeded")?;
                assert_eq!(error.to_string(), "player may not open menus");
                assert_eq!(active.open[&player].menu, outer);
            }
        }
    }
    assert_eq!(menu_contents(&mut java).await?.name(0), Some("Inside"));
    bed.wait_until(|s| s.window.is_some(), WAIT).await?;
    bed.disconnect().await?;
    java.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
