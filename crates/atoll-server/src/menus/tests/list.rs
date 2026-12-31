//! A list from the first look to the number that a click changed. The files
//! of the node are written by hand.

use std::path::PathBuf;

use atoll_control::{
    ClickAnswer, ClickOutcome, LIVE_FILE, ListAnswer, ListRow, ListView, LiveFile, MenuClick,
};

use super::*;

struct Node {
    data: PathBuf,
    link: (atoll_types::InstanceId, u64),
    seen: BTreeSet<u64>,
}

impl Node {
    fn write(&self, commands: &[&str], answers: &[(u64, ClickOutcome)], lists: Vec<ListAnswer>) {
        let answers: Vec<_> = answers
            .iter()
            .map(|&(sequence, outcome)| ClickAnswer { sequence, outcome })
            .collect();
        answer(&self.data, Timestamp::now(), self.link, 1, &answers).unwrap();
        let path = self.data.join(LIVE_FILE);
        let mut file: LiveFile = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        file.values.lists = lists;
        file.values.commands = commands
            .iter()
            .map(|name| ((*name).to_owned(), "trail.list".to_owned()))
            .collect();
        // Rename, so the server never sees half a file or one without rows.
        let next = self.data.join("next");
        std::fs::write(&next, serde_json::to_vec(&file).unwrap()).unwrap();
        std::fs::rename(next, path).unwrap();
    }

    /// The next request of the server.
    async fn next(&mut self) -> Result<MenuClick> {
        let started = Instant::now();
        loop {
            for click in click_files(&self.data)? {
                if self.seen.insert(click.sequence) {
                    return Ok(click);
                }
            }
            ensure!(started.elapsed() < WAIT, "no request");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

fn rows(sequence: u64, quest: ContentId, line: &str, click: Option<&str>) -> Vec<ListAnswer> {
    vec![ListAnswer {
        sequence,
        view: ListView {
            title: "Quests".into(),
            note: None,
            rows: vec![ListRow {
                entry: quest,
                picture: "minecraft:compass".into(),
                name: "First steps".into(),
                lines: vec![line.into()],
                click: click.map(str::to_owned),
            }],
        },
    }]
}

/// Wait for a window with this title and return its contents.
async fn titled(bot: &mut Bot, wanted: &str) -> Result<Window> {
    bot.wait_for(
        |e| matches!(e, BotEvent::Window(WindowPacket::Open { title, .. }) if title == wanted),
        WAIT,
    )
    .await
    .with_context(|| format!("no window {wanted:?}"))?;
    contents(bot).await
}

/// Wait until the first row has this line.
async fn lined(bot: &mut Bot, mut window: Window, line: &str) -> Result<Window> {
    loop {
        let row = window.slots.first().and_then(Option::as_ref);
        if row.is_some_and(|row| row.lines == [line]) {
            return Ok(window);
        }
        window = contents(bot).await?;
    }
}

async fn closed(bot: &mut Bot) -> Result<()> {
    bot.wait_for(
        |e| matches!(e, BotEvent::Window(WindowPacket::Close(_))),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_command_opens_a_list_and_a_click_changes_its_number() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("link");
    std::fs::create_dir(&data)?;
    let link = (atoll_types::InstanceId::generate(), 1);
    let (board, quest) = (ContentId::generate(), ContentId::generate());
    let menu: Menu = serde_json::from_value(json!({
        "locales": {"network_default": "en", "required": [], "fallbacks": {}},
        "list": "trail.list",
    }))?;
    let content = Content {
        menus: BTreeMap::from([(board, menu)]),
        ..Content::default()
    };
    let engine = engine(&dir.path().join("engine")).await?;
    let state = State::new(content, None, None, None, Network::open(&data, link)?);
    let mut commands = start(&engine, state, None, None, None);
    let mut node = Node {
        data,
        link,
        seen: BTreeSet::new(),
    };
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    online(&engine, 1).await;

    // A command that starts to exist completes in the chat at once.
    node.write(&["quests"], &[], Vec::new());
    let known = |e: &BotEvent| matches!(e, BotEvent::Commands(list) if list.windows(6).any(|name| name == b"quests"));
    bot.wait_for(known, WAIT).await?;
    bot.command("quests").await?;
    let asked = node.next().await?;
    assert_eq!((asked.menu, asked.slot), (None, DIRECT_CLICK));
    let list = asked.list.context("no list asked for")?;
    assert_eq!((list.list.as_str(), list.row), ("trail.list", None));
    // The player reads something before the rows are here.
    let empty = titled(&mut bot, "One moment…").await?;
    assert!(empty.name(0).is_none());
    // A request that ended can still be without its rows.
    let done = (asked.sequence, ClickOutcome::Done);
    node.write(&["quests"], &[done], Vec::new());
    sleep(ANSWERS * 3).await;
    let shown = rows(asked.sequence, quest, "Click to accept", Some("accept"));
    node.write(&["quests"], &[done], shown);
    let window = titled(&mut bot, "Quests").await?;
    assert_eq!(window.name(0), Some("First steps"));
    let window = lined(&mut bot, window, "Click to accept").await?;

    press(&mut bot, window, 0).await?;
    let click = node.next().await?;
    let row = click.list.and_then(|list| list.row).context("no row")?;
    assert_eq!((row.entry, row.word.as_str()), (quest, "accept"));
    let taken = (click.sequence, ClickOutcome::Done);
    node.write(&["quests"], &[taken], Vec::new());
    let again = node.next().await?;
    let list = again.list.context("the rows were not read again")?;
    assert_eq!(list.row, None);
    let shown = rows(again.sequence, quest, "0 of 3 steps done", None);
    node.write(&["quests"], &[taken], shown);
    let window = contents(&mut bot).await?;
    let window = lined(&mut bot, window, "0 of 3 steps done").await?;
    // A row without a word is only to read.
    press(&mut bot, window, 0).await?;

    // The menu of the release shows the same list. A refusal closes the
    // empty window and says why.
    let open = Command::Open {
        player: PlayerId(bot.uuid()),
        menu: board,
        page: 0,
        locale: Some("de".into()),
    };
    let line = format!("{PREFIX}{}", serde_json::to_string(&open)?);
    assert!(commands.handle(&line, |_| None)?);
    let asked = node.next().await?;
    assert_eq!(asked.menu, Some(board));
    assert_eq!(asked.list.context("no list")?.locale, "de");
    titled(&mut bot, "Einen Moment…").await?;
    node.write(&[], &[(asked.sequence, ClickOutcome::TooSoon)], Vec::new());
    system(&mut bot, "Please wait a moment").await?;
    closed(&mut bot).await?;

    // The owner switched the command off.
    sleep(REFRESH * 2).await;
    bot.command("quests").await?;
    system(&mut bot, "Unknown or incomplete command").await?;
    assert_eq!(click_files(&node.data)?.len(), node.seen.len());
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
