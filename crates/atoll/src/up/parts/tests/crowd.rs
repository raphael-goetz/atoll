//! A whole lobby opens the same list. No server is needed for that, so the
//! time is what the host itself takes.

use std::{
    sync::atomic::AtomicUsize,
    time::{Duration, Instant},
};

use super::*;

const PLAYERS: usize = 200;
const ENTRIES: usize = 50;
/// The click worker lets two lists of one part run at a time.
const READERS: usize = 2;

#[tokio::test]
async fn a_whole_lobby_opens_a_long_list_at_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let quest = Quest::install(&store, network, player, fixture::folder()).await?;
    let release = quest.copy(&store, ENTRIES - 1)?;
    let host = worker(&store, network).0;
    let read = || {
        host.read(&Reading {
            network,
            player: PlayerRef::generate(),
            release,
            list: "trail.quest_list".into(),
            locale: "en".into(),
            at: 1,
        })
    };
    // The first list compiles the component.
    assert_eq!(read()?.rows.len(), ENTRIES);

    let asked = AtomicUsize::new(0);
    let started = Instant::now();
    thread::scope(|scope| -> std::result::Result<(), ApiError> {
        let readers = [(); READERS].map(|()| {
            scope.spawn(|| {
                while asked.fetch_add(1, Ordering::Relaxed) < PLAYERS {
                    assert_eq!(read()?.rows.len(), ENTRIES);
                }
                Ok(())
            })
        });
        readers
            .into_iter()
            .try_for_each(|reader| reader.join().unwrap())
    })?;
    let took = started.elapsed();
    println!("{PLAYERS} lists with {ENTRIES} entries each took {took:?}");
    // Far above what any machine needs. The number itself is the point.
    assert!(took < Duration::from_secs(120), "{took:?}");
    Ok(())
}
