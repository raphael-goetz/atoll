//! A quest that begins and ends in the lobby, as its players meet it: a
//! command, a row of their own, a sign on the lobby's map and numbers that
//! change.

use super::{
    calm_lobby::{OwnMap, move_in, release_map},
    quest::{TRAIL, Town, forget, install, open_course, publish_course, publish_draft, win},
    *,
};
use atoll_testkit::{
    InteractionChange,
    bedrock::{Bot as Phone, BotOptions as PhoneOptions},
};
use atoll_wire::menus::{ClickMode, WindowPacket};
use tokio::sync::broadcast::error::RecvError;

/// Type the command and wait until the first row of the list reads like this.
async fn quests(bot: &mut Bot, line: &str) -> Result<(i32, i32)> {
    forget(bot);
    bot.command("/quests").await?;
    row(bot, line).await
}

async fn row(bot: &mut Bot, line: &str) -> Result<(i32, i32)> {
    timeout(WAIT, async {
        loop {
            if let BotEvent::Window(WindowPacket::Content {
                window,
                state,
                slots,
                ..
            }) = bot.events().recv().await?
                && let Some(Some(stack)) = slots.first()
                && stack.lines.iter().any(|shown| shown == line)
            {
                return anyhow::Ok((window, state));
            }
        }
    })
    .await
    .with_context(|| format!("waiting for {line:?} in the list"))?
}

/// Whether the command completes in the chat, each time that this changes.
fn completes(event: &BotEvent, wanted: bool) -> bool {
    matches!(event, BotEvent::Commands(list)
        if list.windows(6).any(|name| name == b"quests") == wanted)
}

/// Offer one quest: a win on the course, then the sign in the lobby. Returns
/// the release and the quest.
async fn publish(
    staff: &Client,
    course: &Value,
    hall: &Value,
    lobby: &Value,
) -> Result<(String, Value)> {
    let text = |line: &str| json!({"translations": {}, "packaged": line});
    let locales = json!({"network_default": "en", "required": []});
    let prize = |_: &[Value]| {
        json!({"grants": [{"kind": "currency",
            "currency": "trail:tokens", "amount": 5}]})
    };
    let beacon = |_: &[Value]| json!({"map": hall, "marker": "beacon"});
    let quest = |ids: &[Value]| {
        json!({"title": "Light the lobby", "reward": ids[0], "steps": [
            {"id": "course", "condition": "win", "map": course},
            {"id": "beacon", "condition": "return", "map": hall, "place": ids[1]}]})
    };
    // The click box is as high as the text. Its middle is at eye level.
    let sign = |ids: &[Value]| {
        json!({"locales": locales, "lines": [text("The beacon is dark")],
            "on_click": {"kind": "interact", "family": "trail.quest", "entry": ids[2],
                "action": "turn_in", "place": ids[1]},
            "placements": [{"place": {"kind": "template", "template": lobby},
                "position": [4.5, 65.4, 1.5], "yaw": 0}]})
    };
    let entries: [(&str, &str, Payload<'_>); 4] = [
        ("hub:prize", "atoll.reward", &prize),
        ("hub:beacon", "trail.place", &beacon),
        ("hub:light", "trail.quest", &quest),
        ("hub:sign", "atoll.hologram", &sign),
    ];
    let (release, ids) = publish_entries(staff, &entries).await?;
    Ok((release, ids[2].clone()))
}

/// Staff let one player start the quest over. The player reads about it.
async fn start_over(staff: &Client, bot: &mut Bot, quest: &Value) -> Result<()> {
    let input = json!({"prefix": "visitor", "limit": 8});
    let found = staff.read::<Value>("player.list", &input).await?.output;
    let player = &found["items"][0];
    ensure!(player["name"] == "Visitor", "{found}");
    let input = json!({"player": player["reference"], "quest": quest});
    let done = change(staff, "trail.reset", input.clone()).await?;
    ensure!(done == json!({"reset": true}), "{done}");
    until(bot, |seen| told(seen, "One of your quests starts over."))
        .await
        .context("waiting for the message about the reset")?;
    let again = change(staff, "trail.reset", input).await?;
    ensure!(again == json!({"reset": false}), "{again}");
    Ok(())
}

/// The list on a phone, as soon as its first button reads like this.
pub(super) async fn button(phone: &Phone, line: &str) -> Result<u32> {
    let shown = |form: &Value| {
        let text = form["buttons"][0]["text"].as_str();
        text.is_some_and(|text| text.contains(line))
    };
    phone
        .wait_until(
            |seen| {
                let form = seen.form.as_ref();
                form.is_some_and(|form| shown(&form.content))
            },
            WAIT,
        )
        .await
        .with_context(|| format!("waiting for {line:?} on the phone"))?;
    let form = phone.state().form.as_ref().map(|form| form.id);
    form.context("the form is gone")
}

/// A Bedrock player accepts the quest and leaves.
async fn visit_with_a_phone(staff: &Client) -> Result<()> {
    let address = super::bedrock::enable(staff).await?;
    let phone = Phone::connect(address, PhoneOptions::named("Pocket")).await?;
    phone
        .wait_until(|seen| seen.commands.contains_key("quests"), WAIT)
        .await
        .context("waiting for the command on the phone")?;
    // A part cannot take a name that the network itself offers.
    for name in phone.state().commands.keys() {
        ensure!(
            name == "quests" || atoll_part::command_owner(name).is_some(),
            "nobody reserves /{name}"
        );
    }
    phone.command("/quests").await?;
    let offered = button(&phone, "2 steps").await?;
    phone.answer_form(offered, Some(&json!(0))).await?;
    button(&phone, "0 of 2 steps done").await?;
    phone.disconnect().await?;
    Ok(())
}

/// The click box of the sign after a round. The course has none, so the next
/// one that appears stands in the lobby.
async fn sign_in_the_lobby(mut wire: tokio::sync::broadcast::Receiver<BotEvent>) -> Result<i32> {
    timeout(WAIT, async {
        loop {
            match wire.recv().await {
                Ok(BotEvent::Interaction(InteractionChange::Spawned(id, _))) => return Ok(id),
                Err(RecvError::Closed) => anyhow::bail!("the connection ended"),
                _ => {}
            }
        }
    })
    .await
    .context("waiting for the sign")?
}

#[tokio::test]
async fn a_player_finds_a_quest_with_a_command_and_finishes_it_in_the_lobby() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready, _fixture) =
        game_network(dir.path(), home.path(), 24_680..24_700, &guests).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    let [course, _] = publish_course(&staff).await?;
    let map = OwnMap::from_field(&ready, &staff).await?;
    let world = release_map(&staff, &map.id, &map.revision).await?;
    install(&staff, TRAIL).await?;
    // No game brings the entry of this map, so nothing could point to it.
    let input = json!({"map": map.id, "release": world});
    let saved = change(&staff, "map.entry.save", input).await?;
    publish_draft(&staff, &saved["draft_id"]).await?;
    let templates = json!({"network_id": ready.network_id});
    let templates = staff
        .read::<Vec<Value>>("template.list", &templates)
        .await?
        .output;
    let template = &template_named(&templates, "lobby")?["id"];
    let (release, quest) = publish(&staff, &course, &saved["entry"], template).await?;
    ready.serving_release(&staff, &release).await?;
    let lobby = move_in(&ready, &staff, &map.id, &world).await?;
    open_course(&ready, &staff, &release).await?;

    // What this player starts does not change the rows of the next one.
    visit_with_a_phone(&staff).await?;
    let town = Town {
        ready: &ready,
        staff: &staff,
        lobby,
    };
    let options = BotOptions {
        connect_timeout: WAIT,
        ..collector("Visitor")
    };
    let mut bot = Bot::connect(ready.public, options).await?;
    bot.wait_for(|event| completes(event, true), WAIT)
        .await
        .context("waiting for the command")?;
    town.home(1).await?;
    for visit in 0..2 {
        let (window, state) = quests(&mut bot, "2 steps").await?;
        bot.click_window(window, state, 0, 0, ClickMode::Pickup)
            .await?;
        let (window, _) = row(&mut bot, "0 of 2 steps done").await?;
        bot.close_window(window).await?;
        if visit == 0 {
            start_over(&staff, &mut bot, &quest).await?;
        }
    }

    let wire = bot.events().resubscribe();
    bot.command("/play course").await?;
    until(&mut bot, |seen| told(seen, "go when ready"))
        .await
        .context("waiting for the course")?;
    // A round counts once the network has heard of its start.
    town.wait_for("the start of the round", |_, queue| {
        queue["matches"][0]["phase"] == "running"
    })
    .await?;
    win(&mut bot, "Step complete.").await?;
    town.home(1).await?;
    let sign = sign_in_the_lobby(wire).await?;
    let (window, _) = quests(&mut bot, "Return to the beacon for your reward").await?;
    bot.close_window(window).await?;
    bot.move_to(4.5, 64.0, 3.5).await?;
    aim(&mut bot, [4, 65, 1]).await?;
    bot.interact(sign).await?;
    until(&mut bot, |seen| told(seen, "You lit the beacon."))
        .await
        .context("waiting for the reward")?;
    let (window, _) = quests(&mut bot, "Completed").await?;
    bot.close_window(window).await?;

    // Without its command the list is gone from the chat at once.
    let input = json!({"id": "trail.beacon_quests", "list": "trail.quest_list", "on": false});
    change(&staff, "part.command.set", input).await?;
    bot.wait_for(|event| completes(event, false), WAIT)
        .await
        .context("waiting for the command to go")?;
    bot.disconnect().await?;
    network.shutdown().await
}
