//! Fetch server and waiting-player counts once for the whole gallery. Never
//! turn a missing sample or an inaccessible server into "nobody playing".
use atoll_types::{ApiError, GroupId, Timestamp};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{
    allowed,
    model::{Counts, Game},
};
use crate::{control, instances::read, workspace::Session};

#[derive(Deserialize)]
struct Servers {
    group_id: GroupId,
    generation: u64,
    phase: String,
    runtime: Option<Players>,
    runtime_at: Option<Timestamp>,
    transitions: Vec<Transition>,
}

#[derive(Deserialize)]
struct Transition {
    generation: u64,
    phase: String,
    at: Timestamp,
}

#[derive(Deserialize)]
struct Players {
    connections: Option<u32>,
}

#[derive(Deserialize)]
struct Line {
    tickets: Vec<Ticket>,
}

#[derive(Deserialize)]
struct Ticket {
    room: Option<GroupId>,
    detached: bool,
    connecting: bool,
}

#[derive(Default)]
pub(super) struct Population {
    servers: Vec<Servers>,
    line: Option<Line>,
}

impl Population {
    pub(super) fn counts(&self, game: &Game) -> Counts {
        let Some(live) = &game.live else {
            return Counts::default();
        };
        let mut playing: Option<u32> = None;
        let mut ready_since = None;
        let mut complete = true;
        for server in self.servers.iter().filter(|s| {
            s.group_id == live.group_id
                && matches!(s.phase.as_str(), "ready" | "allocated" | "draining")
        }) {
            if let Some(n) = server.runtime.as_ref().and_then(|r| r.connections)
                && server.runtime_at.is_some()
            {
                playing = Some(playing.unwrap_or_default().saturating_add(n));
            } else {
                complete = false;
            }
            if let Some(first) = server
                .transitions
                .iter()
                .find(|t| t.generation == server.generation && t.phase == "ready")
            {
                ready_since = Some(ready_since.map_or(first.at, |at: Timestamp| at.min(first.at)));
            }
        }
        let waiting = self.line.as_ref().map(|line| {
            line.tickets
                .iter()
                .filter(|t| t.room == Some(live.group_id) && !t.detached && !t.connecting)
                .count()
        });
        Counts {
            playing: playing.filter(|_| complete),
            waiting,
            ready_since,
        }
    }
}

pub(super) fn use_population(
    refresh: Signal<u64>,
) -> Resource<Result<std::rc::Rc<Population>, ApiError>> {
    let session = use_context::<Session>();
    let servers_allowed = use_memo(move || allowed(session, "instance.list"));
    let queue_allowed = use_memo(move || allowed(session, "queue.inspect"));
    let mut keep = super::refresh::use_last("the player counts");
    use_resource(move || async move {
        refresh();
        if !servers_allowed() {
            return keep("none", Ok(std::rc::Rc::default()));
        }
        let client = (session.client)();
        let input = json!({"network_id":session.network});
        let queue = queue_allowed();
        let result = async {
            let servers = control::list(&client, "instance.list", input.clone()).await?;
            let line = if queue {
                Some(read(&client, "queue.inspect", &input).await?)
            } else {
                None
            };
            Ok(std::rc::Rc::new(Population { servers, line }))
        }
        .await;
        keep(if queue { "queue" } else { "servers" }, result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    #[test]
    fn only_observed_live_games_and_people_still_waiting_count() {
        let mut game = game();
        let group = GroupId::generate();
        game.live = Some(serde_json::from_value(json!({
            "group_id":group,"environment":"dev","revision":2,"host":"game.localhost","state":"playing"
        })).unwrap());
        let server = |group_id, n| Servers {
            group_id,
            phase: "allocated".into(),
            generation: 1,
            runtime: Some(Players { connections: n }),
            runtime_at: Some(Timestamp::now()),
            transitions: vec![],
        };
        let ticket = |detached, connecting| Ticket {
            room: Some(group),
            detached,
            connecting,
        };
        let mut data = Population {
            servers: vec![
                server(group, Some(3)),
                server(group, Some(5)),
                server(GroupId::generate(), Some(7)),
            ],
            line: Some(Line {
                tickets: vec![
                    ticket(false, false),
                    ticket(false, true),
                    ticket(true, false),
                ],
            }),
        };
        assert_eq!(data.counts(&game).playing, Some(8));
        assert_eq!(data.counts(&game).waiting, Some(1));
        data.servers[0].runtime_at = None;
        assert_eq!(data.counts(&game).playing, None);
    }
}
