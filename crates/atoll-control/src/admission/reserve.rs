//! Candidate validation and the atomic hold of a named, authenticated roster.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use atoll_routing::{
    CompiledPolicy, Purpose, Replica, RouteRequest,
    seats::{Allocation, Claim, Member, PartyRevision, RequestId, SeatError},
};

use super::{Authority, Context, ResultSeat, check, verify_session};

/// Candidate selected by an edge. A managed installation will reload its
/// own directory and policy in the same transaction that holds the seat.
pub struct Candidate<'a> {
    /// Advisory snapshot at ranking time.
    pub replica: &'a Replica,
    /// Whether this report counts the edge's live sessions.
    pub includes_local: bool,
    /// Trusted standalone policy used during selection.
    pub policy: Arc<CompiledPolicy>,
    /// This attempt is valid only while the named grant is still active.
    pub reclaim: bool,
}

impl<'a> Candidate<'a> {
    fn ordinary(replica: &'a Replica, includes_local: bool) -> Self {
        Self {
            replica,
            includes_local,
            policy: Arc::default(),
            reclaim: false,
        }
    }
}

/// Maximum extra time a trusted edge can request for pack application.
/// The immutable claim carries this deadline to the runtime before Java login.
pub const MAX_PACK_BUDGET: Duration = Duration::from_secs(25);

#[derive(Default)]
struct AdmissionWindow<'a> {
    pack_seconds: u32,
    grant: Option<&'a Claim>,
}

impl Authority {
    /// Supply a trusted standalone directory. Once installed, a caller's
    /// candidate cannot replace it. Managed installations use node reports.
    pub fn publish_directory(
        &self,
        replicas: Vec<Replica>,
        includes_local: bool,
    ) -> ResultSeat<()> {
        self.write(|ledger, context, _| {
            let Context::Standalone(local) = context else {
                return Err(SeatError::Ineligible);
            };
            let mut next = BTreeMap::new();
            for replica in replicas {
                if replica.generation == 0
                    || replica.replica.is_empty()
                    || local
                        .directory
                        .get(&replica.replica)
                        .is_some_and(|(old, _)| old.generation > replica.generation)
                    || next
                        .insert(replica.replica.clone(), (replica, includes_local))
                        .is_some()
                {
                    return Err(SeatError::Stale);
                }
            }
            for (replica, _) in next.values() {
                ledger.fence(replica);
            }
            local.directory = next;
            local.pinned = true;
            Ok(())
        })
    }

    /// Install a verified standalone roster. Managed networks always re-read
    /// the social authority under the admission writer.
    pub fn publish_party(&self, party: PartyRevision, members: Vec<Member>) -> ResultSeat<()> {
        self.write(|_, context, _| {
            let Context::Standalone(local) = context else {
                return Err(SeatError::Ineligible);
            };
            if members.is_empty()
                || members.len() > 16
                || party.revision == 0
                || local
                    .parties
                    .get(&party.party)
                    .is_some_and(|(current, _)| *current >= party.revision)
            {
                return Err(SeatError::Party);
            }
            local.parties.insert(party.party, (party.revision, members));
            Ok(())
        })
    }

    /// Commit one named seat. Facts are trusted edge inputs after access and
    /// sanction checks. Replaying a committed ID never initiates another move.
    pub fn reserve(
        &self,
        id: RequestId,
        member: Member,
        route: &RouteRequest,
        replica: &Replica,
        includes_local: bool,
    ) -> ResultSeat<Claim> {
        self.reserve_routed(
            id,
            member,
            route,
            Candidate::ordinary(replica, includes_local),
        )
    }

    /// Reserve after ranking under a trusted standalone policy. Managed
    /// authorities always use the policy published in the control transaction.
    pub fn reserve_routed(
        &self,
        id: RequestId,
        member: Member,
        route: &RouteRequest,
        candidate: Candidate<'_>,
    ) -> ResultSeat<Claim> {
        self.reserve_routed_with_packs(id, member, route, candidate, Duration::ZERO)
    }

    /// Include one bounded application window when the edge coordinates
    /// packs for a pinned destination. No client packet can renew the hold.
    pub fn reserve_routed_with_packs(
        &self,
        id: RequestId,
        member: Member,
        route: &RouteRequest,
        candidate: Candidate<'_>,
        budget: Duration,
    ) -> ResultSeat<Claim> {
        self.reserve_with_grant(id, member, route, candidate, budget, None)
    }

    /// A planned migration can reclaim only its original grant. Check the
    /// entire source claim under the allocation writer so a release and new
    /// reservation for the same player and generation cannot replace it.
    pub fn reserve_with_grant(
        &self,
        id: RequestId,
        member: Member,
        route: &RouteRequest,
        candidate: Candidate<'_>,
        budget: Duration,
        grant: Option<&Claim>,
    ) -> ResultSeat<Claim> {
        if grant.is_some_and(|pin| {
            pin.member.player != member.player
                || (candidate.reclaim && pin.target != candidate.replica.target())
        }) {
            return Err(SeatError::Stale);
        }
        if budget > MAX_PACK_BUDGET || (!budget.is_zero() && candidate.replica.release.is_none()) {
            return Err(SeatError::Ineligible);
        }
        let seconds = u32::try_from(budget.as_nanos().div_ceil(1_000_000_000))
            .map_err(|_| SeatError::Ineligible)?;
        self.allocate(
            id,
            None,
            &[member],
            route,
            candidate,
            AdmissionWindow {
                pack_seconds: seconds,
                grant,
            },
        )?
        .pop()
        .ok_or(SeatError::Party)
    }

    /// Hold a complete eligible roster at its captured membership revision.
    /// The route represents the access facts common to all party members.
    pub fn reserve_party(
        &self,
        id: RequestId,
        party: PartyRevision,
        members: &[Member],
        route: &RouteRequest,
        replica: &Replica,
        includes_local: bool,
    ) -> ResultSeat<Vec<Claim>> {
        if route.purpose != Purpose::PartyMove {
            return Err(SeatError::Party);
        }
        self.allocate(
            id,
            Some(party),
            members,
            route,
            Candidate::ordinary(replica, includes_local),
            AdmissionWindow::default(),
        )
    }

    fn allocate(
        &self,
        id: RequestId,
        party: Option<PartyRevision>,
        members: &[Member],
        route: &RouteRequest,
        candidate: Candidate<'_>,
        window: AdmissionWindow<'_>,
    ) -> ResultSeat<Vec<Claim>> {
        let AdmissionWindow {
            pack_seconds,
            grant,
        } = window;
        let Candidate {
            replica,
            includes_local,
            policy: edge_policy,
            reclaim,
        } = candidate;
        let bytes = serde_json::to_vec(&(party, members, route, replica.target(), reclaim))
            .map_err(|_| SeatError::Ineligible)?;
        let mut digest = blake3::Hasher::new();
        digest.update(&bytes);
        // Keep existing receipt hashes for ordinary reservations.
        if pack_seconds != 0 {
            digest.update(&pack_seconds.to_be_bytes());
        }
        if let Some(pin) = grant {
            digest.update(pin.reservation.to_string().as_bytes());
        }
        let fingerprint = *digest.finalize().as_bytes();
        self.write(|ledger, mut context, now| {
            self.connected()?;
            ledger.available()?;
            let mut limits = context.limits()?;
            // Apply this only to the per-allocation copy. Never outlive
            // the configured replay window or change the receipt policy.
            if pack_seconds != 0 {
                limits.hold_seconds = limits.hold_seconds.saturating_add(pack_seconds)
                    .min(limits.replay_seconds);
            }
            // An ID outside the replay window is refused even if its receipt
            // still exists. Inside the window, a receipt is authoritative.
            if let Some(previous) = context.receipt(id, &limits, now)? {
                return Err(if previous == fingerprint {
                    SeatError::Replay
                } else {
                    SeatError::Conflict
                });
            }
            // An expired pin allows ordinary fallback. A different live
            // grant must not be consumed by either a reclaim or fallback.
            if let Some(pin) = grant
                && ledger.status(pin, now) != atoll_routing::seats::Status::Grant
                && (reclaim || ledger.grant(pin.member.player, now).is_some())
            {
                return Err(SeatError::Stale);
            }
            // Match seats were charged as one roster before any individual
            // handoff. Only a named, one-use offer can collect that charge.
            if let [member] = members
                && route.purpose == Purpose::PartyMove
                && !reclaim
                && let Some(claim) = context.with_queues(|_, book| book.offer(*member, id, now))?
            {
                context.validate_offer(ledger, &claim, route, replica, now)?;
                context.remember(id, fingerprint, &limits, now)?;
                return Ok(vec![claim]);
            }
            // Ranking and the store write can straddle the grace deadline.
            // A stale grant must take the ordinary fallback path instead.
            if reclaim && (route.purpose != Purpose::Reconnect
                || !matches!(members, [member] if ledger.grant(member.player, now) == Some(replica.target()))) {
                return Err(SeatError::Stale);
            }
            // A lobby has nothing to return to that a player would miss. The
            // address of a waiting room asks for that room and not for the
            // lobby the player just left.
            if reclaim && replica.lobby && context.with_queues(|policy, _| {
                policy.room(&route.host).is_some_and(|room| room.group.to_string() != replica.group)
            })? {
                return Err(SeatError::Ineligible);
            }
            // Check every allocation path under the same writer. Existing
            // occupants can move between ordinary groups without rejoining
            // the admission line. A new login cannot bypass a waiting room.
            let mut lobby_head = None;
            if !reclaim && !context.with_queues(|policy, book| {
                // The host says where a player joined. Whoever has lost their
                // server needs a lobby and not that mode again.
                let host = if route.purpose == Purpose::Fallback { "" } else { route.host.as_str() };
                let room = policy.rooms.iter().any(|r| r.group.to_string() == replica.group);
                if room {
                    // A single-seat room has no match allocator. Protect
                    // shared capacity here against the live directory.
                    lobby_head = book.lobby_head(policy.lobby, now);
                }
                members.iter().all(|member| {
                    let playing = ledger.claims(now).any(|(c, state)| {
                        c.member.player == member.player && state == atoll_routing::seats::Status::Occupied
                    });
                    (playing && !room)
                        || book.allows(policy, now, *member, host, &replica.group)
                })
            })? {
                return Err(SeatError::Full);
            }
            let claims = match &mut context {
                Context::Managed(tx, network, cache, _) => {
                    let network = *network;
                    let tx = &**tx;
                    let directory = cache.get(tx, network, now)?;
                    let dest = directory
                        .replicas
                        .get(&replica.replica)
                        .ok_or(SeatError::Stale)?;
                    check_target(replica, dest)?;
                    if let Some(party) = party {
                        let roster = atoll_social::reservation_roster(
                            tx,
                            network,
                            party.party,
                            party.revision,
                            now,
                        )
                        .map_err(|_| SeatError::Party)?;
                        let references: BTreeSet<_> =
                            members.iter().filter_map(|m| m.reference).collect();
                        if references.len() != members.len()
                            || references.len() != roster.members.len()
                            || roster.members.iter().any(|r| !references.contains(r))
                        {
                            return Err(SeatError::Party);
                        }
                    }
                    for &member in members {
                        verify_session(tx, network, member, dest, check(route.purpose), now)?;
                    }
                    ledger.fence_directory(&directory.replicas);
                    let replicas = directory.replicas.values().map(|r| (r, true));
                    if let Some(head) = lobby_head {
                        head.protect(
                            &mut limits,
                            ledger,
                            &directory.policy,
                            replicas.clone(),
                            Some((tx, network)),
                        );
                    }
                    ledger.allocate(
                        Allocation {
                            members,
                            route,
                            policy: &directory.policy,
                            replica: dest,
                            includes_local: true,
                            limits,
                        },
                        replicas,
                        now,
                    )?
                }
                Context::Standalone(local) => {
                    if edge_policy.revision() < local.policy.revision() {
                        return Err(SeatError::Stale);
                    }
                    local.policy = edge_policy;
                    if let Some(party) = party {
                        let Some((revision, roster)) = local.parties.get(&party.party) else {
                            return Err(SeatError::Party);
                        };
                        if *revision != party.revision
                            || roster.len() != members.len()
                            || !members.iter().all(|member| roster.contains(member))
                        {
                            return Err(SeatError::Party);
                        }
                    }
                    if !local.pinned {
                        if local
                            .directory
                            .get(&replica.replica)
                            .is_some_and(|(old, _)| old.generation > replica.generation)
                        {
                            return Err(SeatError::Stale);
                        }
                        local
                            .directory
                            .insert(replica.replica.clone(), (replica.clone(), includes_local));
                    }
                    let (dest, inclusive) = local
                        .directory
                        .get(&replica.replica)
                        .ok_or(SeatError::Stale)?;
                    check_target(replica, dest)?;
                    ledger.fence(dest);
                    let replicas = local.directory.values().map(|(r, i)| (r, *i));
                    if let Some(head) = lobby_head {
                        head.protect(&mut limits, ledger, &local.policy, replicas.clone(), None);
                    }
                    ledger.allocate(
                        Allocation {
                            members,
                            route,
                            policy: &local.policy,
                            replica: dest,
                            includes_local: *inclusive,
                            limits,
                        },
                        replicas,
                        now,
                    )?
                }
            };
            if reclaim {
                for claim in claims.iter().filter(|claim| claim.placement.is_some()) {
                    context.validate(ledger, claim, claim.member.epoch, now)?;
                }
            }
            context.remember(id, fingerprint, &limits, now)?;
            if let Context::Managed(tx, network, ..) = &mut context {
                let instance = replica.replica.parse().map_err(|_| SeatError::Stale)?;
                crate::scaling::reset_idle(tx, *network, instance).map_err(|_| SeatError::Unavailable)?;
            }
            context.with_queues(|_, book| {
                for claim in &claims {
                    book.allocated(claim);
                }
            })?;
            Ok(claims)
        })
    }
}
fn check_target(expected: &Replica, current: &Replica) -> ResultSeat<()> {
    if expected.generation == 0
        || expected.replica.is_empty()
        || expected.generation != current.generation
        || expected.group != current.group
        || expected.phase != current.phase
        || expected.release != current.release
    {
        return Err(SeatError::Stale);
    }
    Ok(())
}

impl Context<'_> {
    fn validate_offer(
        &self,
        ledger: &atoll_routing::seats::Ledger,
        claim: &Claim,
        route: &RouteRequest,
        replica: &Replica,
        now: atoll_types::Timestamp,
    ) -> ResultSeat<()> {
        if claim.target != replica.target()
            || ledger.status(claim, now) != atoll_routing::seats::Status::Held
        {
            return Err(SeatError::Stale);
        }
        let Self::Managed(tx, network, cache, _) = self else {
            return Err(SeatError::Ineligible);
        };
        let dest = self.destination(claim, now)?;
        check_target(replica, &dest)?;
        let directory = cache.get(&**tx, *network, now)?;
        let seconds =
            u64::try_from(now.into_jiff().as_second()).map_err(|_| SeatError::Unavailable)?;
        if route.role() != claim.role || !directory.policy.allows_held(route, &dest, seconds) {
            return Err(SeatError::Ineligible);
        }
        self.validate(ledger, claim, claim.member.epoch, now)
    }
}
