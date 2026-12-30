//! HUD delivery in a running engine, observed as the packets a stock client renders.

use std::{collections::BTreeMap, error::Error, path::Path, sync::Arc, time::Duration};

use atoll_content::{
    ContentId, ContentSet, HudCommand, HudHandle, HudHandleId, HudRegistry, HudView,
    bitmap_advance,
    rich_text::{Value, Values},
};
use atoll_pumpkin::{
    Engine, EngineConfig, HudContent, HudDeliveryError, HudScope, Huds, RunningEngine, WorldKind,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{PlayerId, ReleaseId};
use atoll_wire::hud::HudPacket;
use serde_json::json;
use tokio::time::{Instant, sleep};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(20);
pub(crate) const COIN: char = '\u{e000}';

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}")
        .parse()
        .unwrap_or_else(|_| unreachable!())
}

const FONT: usize = 1;
pub(crate) const ACTION: usize = 2;
pub(super) const BOSS: usize = 3;
pub(super) const TITLE: usize = 4;
pub(super) const SUBTITLE: usize = 5;
pub(super) const SIDEBAR: usize = 6;
const NOTICE: usize = 7;

/// One coin icon and a localized line per surface. The notice lasts a second.
pub(crate) fn registry() -> Result<HudRegistry> {
    let hash = "a".repeat(64);
    let coin =
        json!({"kind":"bitmap","source":{"path":"ui:coin.png","hash":hash},"height":8,"ascent":7});
    let mut entries = vec![json!({"id":id(FONT),"key":"ui:icons","schema_version":1,
        "definition":{"kind":"font","data":{"glyphs":{"coin":coin}}}})];
    for (n, surface, en, de) in [
        (ACTION, "action_bar", "Coins", "Münzen"),
        (BOSS, "boss_bar", "Boss", "Endgegner"),
        (TITLE, "title", "Welcome", "Willkommen"),
        (SUBTITLE, "subtitle", "Have fun", "Viel Spaß"),
        (SIDEBAR, "sidebar", "Kills", "Abschüsse"),
        (NOTICE, "notice", "Alert", "Achtung"),
    ] {
        let duration = (surface == "notice").then_some(20);
        entries.push(json!({"id":id(n),"key":format!("ui:{surface}"),"schema_version":1,
            "definition":{"kind":"hud","data":{"surface":surface,"duration_ticks":duration,
                "elements":[{"anchor":"center","parts":[
                    {"kind":"icon","glyph":{"font":id(FONT),"glyph":"coin"}},
                    {"kind":"space","advance":2},
                    {"kind":"text","packaged":format!("{en} "),"translations":{"de":format!("{de} ")}},
                    {"kind":"number","value":"coins"}
                ]}]}}}));
    }
    let content: ContentSet = serde_json::from_value(json!({
        "assets":{"ui:coin.png":hash}, "entries":entries
    }))?;
    Ok(HudRegistry::compile(
        &content,
        &BTreeMap::from([(id(FONT), BTreeMap::from([("coin".into(), COIN)]))]),
        &BTreeMap::from([(
            id(FONT),
            BTreeMap::from([("coin".into(), bitmap_advance(8, 8, 8)?)]),
        )]),
    )?)
}

pub(super) async fn start(
    dir: &Path,
    release: Option<ReleaseId>,
    direct_pack: bool,
) -> Result<(RunningEngine, Huds)> {
    let engine = Engine::start(EngineConfig {
        data_dir: dir.to_owned(),
        port: 0,
        online_mode: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    })
    .await?;
    let huds = engine.install_huds(HudContent {
        registry: Arc::new(registry()?),
        release,
        direct_pack,
    })?;
    Ok((engine, huds))
}

pub(crate) fn view(release: ReleaseId, hud: usize, locale: &str, coins: i64) -> HudView {
    HudView {
        release,
        hud: id(hud),
        locale: locale.into(),
        values: Values::from([("coins".into(), Value::Int(coins))]),
    }
}

/// Wait for a HUD packet and return it.
async fn hud(bot: &mut Bot, check: impl Fn(&HudPacket) -> bool) -> Result<HudPacket> {
    match bot
        .wait_for(|e| matches!(e, BotEvent::Hud(p) if check(p)), WAIT)
        .await?
    {
        BotEvent::Hud(packet) => Ok(packet),
        _ => unreachable!(),
    }
}

fn action_bar(text: &str) -> impl Fn(&HudPacket) -> bool + '_ {
    move |p| matches!(p, HudPacket::ActionBar(t) if t.contains(text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn viewers_get_every_surface_in_their_locale_with_expiry_and_restoration() -> Result {
    let dir = tempfile::tempdir()?;
    let release = ReleaseId::generate();
    let (engine, huds) = start(dir.path(), None, true).await?;
    let mut alpha = Bot::connect(engine.local_addr(), BotOptions::named("Alpha")).await?;
    let mut beta = Bot::connect(engine.local_addr(), BotOptions::named("Beta")).await?;
    let (a, b) = (PlayerId(alpha.uuid()), PlayerId(beta.uuid()));
    let wait_online = Instant::now();
    while engine.online_players().len() < 2 && wait_online.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    // The bot reports en_us. A view may name any locale.
    assert_eq!(huds.locale(a).as_deref(), Some("en-US"));
    let scope_a = huds.open_scope(a, HudScope::Server)?;
    let scope_b = huds.open_scope(b, HudScope::Match)?;
    let handle = |viewer, scope| HudHandle {
        viewer,
        scope,
        id: HudHandleId::generate(),
    };
    let mut handles = Vec::new();
    for n in [ACTION, BOSS, TITLE, SUBTITLE, SIDEBAR] {
        let (ha, hb) = (handle(a, scope_a), handle(b, scope_b));
        huds.apply(HudCommand::Create {
            handle: ha,
            view: view(release, n, "en", 3),
        })?;
        huds.apply(HudCommand::Create {
            handle: hb,
            view: view(release, n, "de-AT", 4),
        })?;
        handles.push((n, ha, hb));
    }

    // Same handles, different locales. Icons arrive as their glyphs.
    let packet = hud(&mut alpha, action_bar("Coins 3")).await?;
    assert!(matches!(&packet, HudPacket::ActionBar(t) if t.contains(COIN)));
    hud(&mut beta, action_bar("Münzen 4")).await?;
    let boss = |text: &'static str| move |p: &HudPacket| matches!(p, HudPacket::BossAdded { title, .. } if title.contains(text));
    hud(&mut alpha, boss("Boss 3")).await?;
    hud(&mut beta, boss("Endgegner 4")).await?;
    hud(&mut alpha, |p| {
        matches!(p, HudPacket::TitleTimes { fade_in: 0, .. })
    })
    .await?;
    hud(
        &mut alpha,
        |p| matches!(p, HudPacket::Subtitle(t) if t.contains("Have fun 3")),
    )
    .await?;
    hud(
        &mut alpha,
        |p| matches!(p, HudPacket::Title(t) if t.contains("Welcome 3")),
    )
    .await?;
    hud(
        &mut beta,
        |p| matches!(p, HudPacket::Title(t) if t.contains("Willkommen 4")),
    )
    .await?;
    hud(
        &mut alpha,
        |p| matches!(p, HudPacket::DisplayObjective { slot: 1, name } if name == "atoll_hud"),
    )
    .await?;
    let row = |text: &'static str| move |p: &HudPacket| matches!(p, HudPacket::Score { display: Some(t), .. } if t.contains(text));
    hud(&mut alpha, row("Kills 3")).await?;
    hud(&mut beta, row("Abschüsse 4")).await?;
    assert_eq!(huds.shown(a).len(), 5);

    // A handle is never authorization: another viewer's scope is refused.
    let forged = HudHandle {
        viewer: a,
        ..handles[0].2
    };
    assert!(matches!(
        huds.apply(HudCommand::Remove { handle: forged }),
        Err(HudDeliveryError::Scope | HudDeliveryError::Handle)
    ));

    // An update changes only the bound value.
    huds.apply(HudCommand::Update {
        handle: handles[0].1,
        view: view(release, ACTION, "en", 9),
    })?;
    hud(&mut alpha, action_bar("Coins 9")).await?;

    // A notice covers the action bar, then the covered line comes back.
    huds.apply(HudCommand::Create {
        handle: handle(a, scope_a),
        view: view(release, NOTICE, "en", 1),
    })?;
    hud(&mut alpha, action_bar("Alert 1")).await?;
    let shown = Instant::now();
    hud(&mut alpha, action_bar("Coins 9")).await?;
    assert!(shown.elapsed() >= Duration::from_millis(700));
    assert_eq!(huds.shown(a).len(), 5);

    // Persistent action bars are refreshed before the client fades them.
    hud(&mut alpha, action_bar("Coins 9")).await?;

    // After a respawn every presentation is sent again.
    engine.run_console_command("kill Alpha").await?;
    hud(&mut alpha, boss("Boss 3")).await?;
    hud(
        &mut alpha,
        |p| matches!(p, HudPacket::Objective { name, mode: 0 } if name == "atoll_hud"),
    )
    .await?;
    hud(&mut alpha, row("Kills 3")).await?;
    hud(
        &mut alpha,
        |p| matches!(p, HudPacket::Title(t) if t.contains("Welcome 3")),
    )
    .await?;

    // Removing a sidebar row resets its score; the last row removes the objective.
    huds.apply(HudCommand::Remove {
        handle: handles[4].1,
    })?;
    hud(&mut alpha, |p| matches!(p, HudPacket::ResetScore { .. })).await?;
    hud(&mut alpha, |p| {
        matches!(p, HudPacket::Objective { mode: 1, .. })
    })
    .await?;
    huds.apply(HudCommand::Remove {
        handle: handles[1].1,
    })?;
    hud(&mut alpha, |p| matches!(p, HudPacket::BossRemoved(_))).await?;

    // Leaving ends every scope of that viewer.
    alpha.disconnect().await?;
    beta.disconnect().await?;
    let left = Instant::now();
    while huds.viewer_count() > 0 && left.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(huds.viewer_count(), 0);
    assert!(huds.shown(a).is_empty() && huds.shown(b).is_empty());
    assert!(matches!(
        huds.apply(HudCommand::Remove {
            handle: handles[0].1
        }),
        Err(HudDeliveryError::Offline)
    ));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewer_without_the_pack_gets_text_only() -> Result {
    let dir = tempfile::tempdir()?;
    let release = ReleaseId::generate();
    let (engine, huds) = start(dir.path(), Some(release), false).await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Plain")).await?;
    let viewer = PlayerId(bot.uuid());
    let joined = Instant::now();
    while engine.online_players().is_empty() && joined.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    let scope = huds.open_scope(viewer, HudScope::Server)?;
    let handle = HudHandle {
        viewer,
        scope,
        id: HudHandleId::generate(),
    };
    // A view of another release is refused.
    assert!(matches!(
        huds.apply(HudCommand::Create {
            handle,
            view: view(ReleaseId::generate(), ACTION, "en", 2),
        }),
        Err(HudDeliveryError::Release)
    ));
    huds.apply(HudCommand::Create {
        handle,
        view: view(release, ACTION, "en", 2),
    })?;
    let HudPacket::ActionBar(text) = hud(&mut bot, action_bar("Coins 2")).await? else {
        unreachable!()
    };
    assert!(!text.contains(COIN), "{text:?}");
    assert_eq!(text, "Coins 2");
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
