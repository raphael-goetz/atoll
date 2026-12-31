use super::*;
use atoll_pumpkin::{MenuEventKind, MenuStack, MenuView};
use atoll_wire::menus::{ClickMode, WindowPacket};
use serde_json::json;

fn shop(page: u32) -> MenuView {
    let choice = MenuStack {
        index: 0,
        item: "minecraft:paper".into(),
        model: None,
        count: 1,
        name: json!({"text":format!("Ticket {page}")}),
        lines: Vec::new(),
        action: Some(page),
    };
    MenuView {
        title: json!({"text":"Tickets"}),
        rows: 1,
        list: false,
        slots: vec![
            choice.clone(),
            MenuStack {
                index: 4,
                action: None,
                name: json!({"text":"Info"}),
                ..choice.clone()
            },
            MenuStack {
                index: 8,
                item: "minecraft:arrow".into(),
                name: json!({"text":"Next"}),
                action: Some(42),
                ..choice
            },
        ],
    }
}

async fn java_click(bot: &mut Bot, index: i16) -> Result<()> {
    let event = bot.wait_for(|e| matches!(e, BotEvent::Window(WindowPacket::Content { window, slots, .. })
        if *window != 0 && slots.first().and_then(Option::as_ref).and_then(|item|item.name.as_deref())==Some("Ticket 1")), WAIT).await?;
    let BotEvent::Window(WindowPacket::Content { window, state, .. }) = event else {
        anyhow::bail!("no Java menu")
    };
    bot.click_window(window, state, index, 0, ClickMode::Pickup)
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_and_use_a_chest_without_moving_icons_or_replaying_a_page() -> Result<()> {
    scenario(chest).await
}

async fn chest(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (menus, mut events) = server.install_menus();
    let (mut java, bed) = join(server, address).await?;
    let a = PlayerId(java.uuid());
    let b = PlayerId(bed.uuid());
    let page = shop(1);
    let javarev = menus.open(a, &page)?;
    menus.open(b, &page)?;
    java_click(&mut java, 8).await?;
    let next = timeout(WAIT, events.recv()).await?.context("Java click")?;
    assert_eq!(
        (next.player, next.revision, next.kind),
        (a, javarev, MenuEventKind::Action(42))
    );
    bed.wait_until(
        |s| {
            s.window.is_some_and(|w| {
                s.containers.get(&u32::from(w.id)).is_some_and(|slots| {
                    slots.len() == 27
                        && slots[0]
                            .display_name
                            .as_deref()
                            .is_some_and(|s| s.contains("Ticket 1"))
                        && slots[4]
                            .display_name
                            .as_deref()
                            .is_some_and(|s| s.contains("Info"))
                        && slots[8]
                            .display_name
                            .as_deref()
                            .is_some_and(|s| s.contains("Next"))
                })
            })
        },
        WAIT,
    )
    .await?;
    let window = bed.state().window.context("chest")?;
    let id = u32::from(window.id);
    let seen = |slot: usize| {
        bed.state().containers[&id][slot]
            .net_id
            .context("missing token")
    };
    let (ticket, arrow) = (seen(0)?, seen(8)?);
    let mut read = async || {
        let response = timeout(WAIT, events.recv())
            .await?
            .context("menu response")?;
        assert_eq!(response.player, b);
        Ok::<_, anyhow::Error>(response)
    };
    bed.click_seen(4, seen(4)?).await?;
    assert_eq!(read().await?.kind, MenuEventKind::Refused);
    let mut bound = page.clone();
    bound.slots[0].name = json!({"text":"Ticket 1 updated"});
    let updated = menus.refresh(b, &bound)?;
    bed.click_seen(8, arrow).await?;
    let next = read().await?;
    assert_eq!(
        (next.kind, next.revision),
        (MenuEventKind::Action(42), updated)
    );
    bed.click_seen(8, arrow).await?;
    assert_eq!(read().await?.kind, MenuEventKind::Refused);
    let second = menus.update(b, &shop(2))?;
    bed.click_seen(0, ticket).await?;
    assert_eq!(read().await?.kind, MenuEventKind::Refused);
    bed.wait_until(
        |s| {
            s.containers[&id][0]
                .display_name
                .as_deref()
                .is_some_and(|s| s.contains("Ticket 2"))
        },
        WAIT,
    )
    .await?;
    bed.click_seen(0, seen(0)?).await?;
    let click = read().await?;
    assert_eq!(
        (click.kind, click.revision),
        (MenuEventKind::Action(2), second)
    );
    assert!(server.inventory(b.0)?.is_empty());
    bed.close_window(i32::from(window.id)).await?;
    assert_eq!(read().await?.kind, MenuEventKind::Closed);
    bed.wait_until(|s| s.window.is_none(), WAIT).await?;
    menus.close(a)?;
    assert_eq!(menus.viewer_count(), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spectators_can_still_choose_a_menu_action_without_taking_the_icon() -> Result<()> {
    scenario(async |server, address| {
        let (menus, mut events) = server.install_menus();
        let (mut java, bed) = join(server, address).await?;
        server.run_console_command("gamemode spectator @a").await?;
        java.wait_for(|e| matches!(e, BotEvent::GameMode(3)), WAIT)
            .await?;
        bed.wait_until(|s| s.gamemode == 6, WAIT).await?;

        let (a, b) = (PlayerId(java.uuid()), PlayerId(bed.uuid()));
        for viewer in [a, b] {
            ensure!(menus.viewer(viewer)?.spectator);
            menus.open(viewer, &shop(1))?;
        }
        java_click(&mut java, 8).await?;
        let arrow = |s: &bedrock::State| s.containers.get(&u32::from(s.window?.id))?.get(8)?.net_id;
        bed.wait_until(|s| arrow(s).is_some(), WAIT).await?;
        let token = arrow(&bed.state()).context("missing arrow")?;
        bed.click_seen(8, token).await?;
        let mut pending = std::collections::BTreeSet::from([a, b]);
        while !pending.is_empty() {
            let event = timeout(WAIT, events.recv())
                .await?
                .context("spectator choice")?;
            assert_eq!(event.kind, MenuEventKind::Action(42));
            ensure!(pending.remove(&event.player), "duplicate choice");
            ensure!(server.inventory(event.player.0)?.is_empty());
        }
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_and_use_a_list_and_dismiss_only_the_current_form() -> Result<()> {
    scenario(forms).await
}

async fn forms(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (menus, mut events) = server.install_menus();
    let (mut java, bed) = join(server, address).await?;
    let mut list = shop(1);
    list.slots.truncate(1);
    let (a, b) = (PlayerId(java.uuid()), PlayerId(bed.uuid()));
    menus.open(a, &list)?;
    let first = menus.open(b, &list)?;
    java_click(&mut java, 0).await?;
    let action = timeout(WAIT, events.recv()).await?.context("Java click")?;
    assert_eq!((action.player, action.kind), (a, MenuEventKind::Action(1)));
    bed.wait_until(|s| s.form.is_some(), WAIT).await?;
    let form = bed.state().form.clone().context("missing list")?;
    assert!(
        form.content["buttons"][0]["text"]
            .as_str()
            .is_some_and(|s| s.contains("Ticket 1"))
    );
    bed.answer_form(form.id, Some(&json!(0))).await?;
    let action = timeout(WAIT, events.recv())
        .await?
        .context("Bedrock choice")?;
    assert_eq!(
        (action.player, action.kind, action.revision),
        (b, MenuEventKind::Action(1), first)
    );
    bed.answer_form(form.id, Some(&json!(0))).await?;
    bed.wait_until(
        |s| s.form.as_ref().is_some_and(|next| next.id != form.id),
        WAIT,
    )
    .await?;
    let stale = bed.state().form.as_ref().context("repeat menu")?.id;
    list.slots[0].action = Some(2);
    list.slots[0].name = json!({"text":"Ticket 2"});
    menus.update(b, &list)?;
    bed.wait_until(
        |s| s.form.as_ref().is_some_and(|next| next.id != stale),
        WAIT,
    )
    .await?;
    let latest = bed.state().form.as_ref().context("updated list")?.id;
    bed.answer_form(stale, Some(&json!(0))).await?;

    // Rows of a part come with lines, a sentence and arrows.
    let mut rows = shop(3);
    rows.list = true;
    rows.slots[0].lines = vec![
        json!({"text":"2 of 3 done"}),
        json!({"text":"Click to go on"}),
    ];
    let paged = menus.update(b, &rows)?;
    bed.wait_until(
        |s| s.form.as_ref().is_some_and(|next| next.id != latest),
        WAIT,
    )
    .await?;
    let form = bed.state().form.clone().context("list with rows")?;
    assert_eq!(form.content["content"], "Info");
    let texts: Vec<_> = form.content["buttons"]
        .as_array()
        .context("buttons")?
        .iter()
        .map(|button| button["text"].clone())
        .collect();
    assert_eq!(texts, ["Ticket 3\n2 of 3 done\nClick to go on", "Next"]);
    bed.answer_form(form.id, Some(&json!(1))).await?;
    let action = timeout(WAIT, events.recv()).await?.context("the arrow")?;
    assert_eq!(
        (action.player, action.kind, action.revision),
        (b, MenuEventKind::Action(42), paged)
    );
    bed.wait_until(
        |s| s.form.as_ref().is_some_and(|next| next.id != form.id),
        WAIT,
    )
    .await?;
    let latest = bed.state().form.as_ref().context("repeated list")?.id;
    bed.answer_form(latest, None).await?;
    let closed = timeout(WAIT, events.recv()).await?.context("closed")?;
    assert_eq!((closed.player, closed.kind), (b, MenuEventKind::Closed));
    assert_eq!(menus.viewer_count(), 1);
    menus.close(a)?;
    Ok(())
}
