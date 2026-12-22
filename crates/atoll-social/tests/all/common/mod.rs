//! Shared in-process social test installation with a virtual clock.

use atoll_social::{Change, commit, overview, session};
use atoll_store::{ReadTransaction, Storage, Store};
use atoll_types::{
    InstanceId, NetworkId, Timestamp,
    players::{PlayerRef, SessionEpoch},
    social::{
        Activity, FriendAction, FriendChange, InviteRequest, PartyAction, SessionEvent, SocialView,
    },
};

pub(super) struct Network {
    pub(super) store: Store,
    pub(super) id: NetworkId,
    pub(super) now: Timestamp,
    _dir: tempfile::TempDir,
}

impl Network {
    pub(super) fn tail(&self) -> u64 {
        self.store.read(ReadTransaction::outbox_tail).unwrap()
    }

    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            store: Store::open(dir.path()).unwrap(),
            id: NetworkId::generate(),
            now: Timestamp::now(),
            _dir: dir,
        }
    }

    pub(super) fn change(&self, actor: PlayerRef, change: Change) -> atoll_store::Result<()> {
        self.store.write(|tx| {
            commit(tx, self.id, actor, &change, self.now)?;
            Ok(())
        })
    }

    pub(super) fn view(&self, player: PlayerRef) -> SocialView {
        self.store
            .read(|tx| Ok(overview(tx, self.id, player, self.now)?))
            .unwrap()
    }

    pub(super) fn connect(
        &self,
        player: PlayerRef,
        activity: Activity,
    ) -> (SessionEpoch, InstanceId) {
        let epoch = SessionEpoch::generate();
        let server = InstanceId::generate();
        self.event(player, SessionEvent::Connected { epoch, server });
        self.activity(player, epoch, activity, 1);
        (epoch, server)
    }

    pub(super) fn activity(
        &self,
        player: PlayerRef,
        epoch: SessionEpoch,
        activity: Activity,
        sequence: u64,
    ) {
        self.event(
            player,
            SessionEvent::Activity {
                epoch,
                activity,
                group: None,
                sequence,
            },
        );
    }

    pub(super) fn event(&self, player: PlayerRef, event: SessionEvent) {
        self.store
            .write(|tx| {
                session(tx, self.id, player, event, self.now)?;
                Ok(())
            })
            .unwrap();
    }

    pub(super) fn befriend(&self, a: PlayerRef, b: PlayerRef) {
        for (actor, target, action) in [(a, b, FriendAction::Request), (b, a, FriendAction::Accept)]
        {
            self.change(actor, Change::Friend(FriendChange { target, action }))
                .unwrap();
        }
    }

    pub(super) fn add_member(&self, leader: PlayerRef, member: PlayerRef) {
        self.befriend(leader, member);
        self.change(leader, invite(member)).unwrap();
        let offer = self.view(member).invites[0];
        self.change(
            member,
            Change::Party(PartyAction::Accept {
                party: offer.party,
                invite: offer.id,
            }),
        )
        .unwrap();
    }
}

pub(super) fn invite(recipient: PlayerRef) -> Change {
    Change::Party(PartyAction::Invite {
        request: InviteRequest { recipient },
    })
}
