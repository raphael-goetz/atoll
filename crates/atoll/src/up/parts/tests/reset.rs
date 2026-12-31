//! Staff help one player. They name the player and the quest, and the host
//! finds out what both are in this network.

use atoll_control::settlement::Pins;
use atoll_types::ContentId;

use super::*;

const RESET: &str = "trail.reset";

struct Desk {
    host: Arc<Host>,
    registry: Registry,
    staff: Context,
    quest: Quest,
}

impl Desk {
    async fn open(store: &Store) -> anyhow::Result<Self> {
        let network = NetworkId::generate();
        let player = fixture::visitor(store, network)?;
        let quest = Quest::install(store, network, player, fixture::folder()).await?;
        let host = Arc::new(worker(store, network).0);
        let auth = Authenticator::new(store.clone()).with_part_service(host.clone());
        let scope = format!("network:{network}");
        Ok(Self {
            staff: staff(&auth, scope, &["trail.progress.write"]),
            registry: atoll_auth::registry()?,
            host,
            quest,
        })
    }

    fn input(&self) -> Value {
        json!({"quest": self.quest.pins.root.id, "player": self.quest.player})
    }

    async fn reset(&self) -> anyhow::Result<bool> {
        let (_, ctx, call) = plan(&self.registry, &self.staff, RESET, &self.input()).await?;
        let output = self.registry.dispatch(&ctx, RESET, call).await?;
        Ok(output["reset"] == true)
    }

    async fn refused(&self, field: &str, value: impl serde::Serialize) -> ApiError {
        let mut input = self.input();
        input[field] = json!(value);
        let result = plan(&self.registry, &self.staff, RESET, &input).await;
        result.err().unwrap()
    }

    /// The component's work, for a request that lies about both.
    fn prepare(&self, player: PlayerRef) -> std::result::Result<Job, ApiError> {
        let mut request = self.quest.interaction("reset");
        request.trigger.kind.clone_from(&request.consumer);
        request.trigger.body = json!({});
        request.caller = Caller::Staff("helper".into());
        request.arguments = self.input();
        request.arguments["player"] = json!(player);
        request.subject = Some(PlayerRef::generate());
        request.pins.as_mut().unwrap().release = atoll_types::ReleaseId::generate();
        self.host.prepare(&request)
    }

    /// The version of the quest that this player plays or would start.
    fn version(&self, player: PlayerRef) -> std::result::Result<Pins, ApiError> {
        let seen = self.prepare(player)?.observed();
        Ok(serde_json::from_value(seen[0].clone()).unwrap())
    }

    fn play(&self, actions: &[&str]) -> Result<()> {
        for action in actions {
            let event = match *action {
                "win" => self.quest.win(InstanceId::generate(), 1),
                action => self.quest.interaction(action),
            };
            deliver(&self.host, &event)?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn staff_let_one_player_start_over_until_the_reward_is_paid() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let desk = Desk::open(&store).await?;
    let quest = &desk.quest;
    assert!(!desk.reset().await?, "nothing has begun");

    desk.play(&["accept", "win"])?;
    let (review, ctx, call) = plan(&desk.registry, &desk.staff, RESET, &desk.input()).await?;
    assert_eq!(review.impact.resources, [quest.player.to_string()]);
    assert_eq!(
        review.impact.changes,
        json!({"result": {"reset": true}, "effects": [
            {"effect": "atoll.change", "state": "trail.progress", "removed": true},
            {"effect": "atoll.notify", "message": "trail.beacon_quests:trail.reset"}
        ]})
    );
    // The player goes on while somebody reads this.
    desk.play(&["win"])?;
    let late = desk.registry.dispatch(&ctx, RESET, call).await;
    assert!(atoll_ops::is_stale_plan(&late.unwrap_err()));
    assert_eq!(progress(&desk.host, quest)?["step"], "beacon");
    assert!(desk.reset().await?);
    assert!(!desk.reset().await?, "the record is gone");

    desk.play(&["accept", "win", "win", "turn_in"])?;
    assert_eq!(tokens(&store, quest)?, 10);
    assert!(!desk.reset().await?);
    assert_eq!(progress(&desk.host, quest)?["status"], "completed");
    Ok(())
}

#[tokio::test]
async fn nobody_brings_a_stranger_or_an_entry_that_is_not_published() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut desk = Desk::open(&store).await?;
    desk.play(&["accept"])?;
    let elsewhere = fixture::visitor(&store, NetworkId::generate())?;
    for player in [PlayerRef::generate(), elsewhere] {
        let error = desk.refused("player", player).await;
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message.contains("never been on this network"));
    }
    let draft = desk.quest.draft(&store)?;
    for entry in [ContentId::generate(), draft, desk.quest.place] {
        let error = desk.refused("quest", entry).await;
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message.contains("Publish it first"), "{error:?}");
    }
    let auth = Authenticator::new(store.clone()).with_part_service(desk.host.clone());
    let scope = desk.staff.principal.scope.clone();
    desk.staff = staff(&auth, scope, &["trail.progress.read"]);
    let error = desk.refused("player", desk.quest.player).await;
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(progress(&desk.host, &desk.quest)?["status"], "active");
    Ok(())
}

#[tokio::test]
async fn whoever_started_a_quest_keeps_its_version_until_the_reset() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let desk = Desk::open(&store).await?;
    let quest = &desk.quest;
    let other = fixture::visitor(&store, quest.network)?;
    desk.play(&["accept"])?;
    let second = quest.revise(&store, "Second evening")?;
    assert_eq!(desk.version(quest.player)?, quest.pins);
    assert_eq!(desk.version(other)?, second);

    // A plan of one version cannot run on the next one.
    let late = desk.prepare(other)?;
    let third = quest.revise(&store, "Third evening")?;
    let error = store.write(|tx| late.commit(tx)).unwrap_err();
    assert_eq!(ApiError::from(error).code, ErrorCode::Conflict);
    assert_eq!(desk.version(other)?, third);

    // The quest leaves the content, but not whoever still plays it.
    quest.retire(&store)?;
    assert_eq!(desk.version(quest.player)?, quest.pins);
    assert!(desk.version(other).is_err());
    assert!(desk.reset().await?);
    assert_eq!(
        desk.version(quest.player).unwrap_err().code,
        ErrorCode::NotFound
    );
    Ok(())
}
