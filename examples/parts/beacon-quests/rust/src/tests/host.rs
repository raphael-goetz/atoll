//! A single-record test double for the guarantees the recipes need from the host.

use super::*;

#[derive(Default)]
struct Host {
    receipts: BTreeMap<(String, String, String), Proposal>,
}

impl Host {
    fn commit(
        &mut self,
        live: &mut Delivery,
        recipe: &str,
        reads: &[&Delivery],
        proposal: &Proposal,
    ) -> Result<Proposal, &'static str> {
        let key = (
            reads[0].trigger.id.clone(),
            recipe.to_owned(),
            reads[0].state[0].enrolment.clone().unwrap(),
        );
        if let Some(first) = self.receipts.get(&key) {
            return Ok(first.clone());
        }
        if reads.iter().any(|step| {
            step.trigger.id != key.0
                || step.state != live.state
                || step.definitions != live.definitions
        }) {
            return Err("stale read");
        }
        apply(live, proposal);
        self.receipts.insert(key, proposal.clone());
        Ok(proposal.clone())
    }
}

fn two_wins() -> Delivery {
    let mut result = round();
    let mut quest = fixture()["quest"].clone();
    let steps = quest["steps"].as_array_mut().unwrap();
    let mut second = steps[0].clone();
    second["id"] = "again".into();
    steps.insert(1, second);
    result.definitions[0].value = quest.to_string();
    result
}

fn advance(read: &Delivery, action: &Delivery) -> Proposal {
    let mut call = action.clone();
    call.arguments = Quests::handle(read.clone()).unwrap().output;
    call.function = "advance".into();
    Quests::handle(call).unwrap()
}

#[test]
fn replayed_win_does_not_count_for_a_second_step_on_the_same_map() {
    let mut host = Host::default();
    let mut live = two_wins();
    let first = live.clone();
    let proposal = advance(&first, &first);
    let receipt = host
        .commit(&mut live, "trail.advance", &[&first], &proposal)
        .unwrap();
    let retry = live.clone();
    let proposal = advance(&retry, &retry);
    assert_eq!(proposal.changes[0].expected, live.state[0].version);
    assert_ne!(proposal, receipt);
    assert_eq!(
        host.commit(&mut live, "trail.advance", &[&retry], &proposal),
        Ok(receipt)
    );
    assert_eq!(live.state, retry.state);
}

#[test]
fn a_current_write_cannot_reuse_a_stale_qualification() {
    let mut live = two_wins();
    let condition = live.clone();
    let concurrent = advance(&condition, &condition);
    apply(&mut live, &concurrent);
    let action = live.clone();
    let proposal = advance(&condition, &action);
    assert_eq!(proposal.changes[0].expected, live.state[0].version);
    assert_eq!(
        Host::default().commit(
            &mut live,
            "trail.advance",
            &[&condition, &action],
            &proposal
        ),
        Err("stale read")
    );
    assert_eq!(live.state, action.state);
}

#[test]
fn deletion_keeps_the_version_ahead_of_an_old_create() {
    let pending = delivery();
    let create = Quests::handle(pending.clone()).unwrap();
    let mut live = pending.clone();
    apply(&mut live, &create);
    let mut delete = output(Value::Null);
    delete.changes.push(Change {
        handle: live.state[0].handle.clone(),
        expected: live.state[0].version,
        value: None,
    });
    apply(&mut live, &delete);
    assert!(live.state[0].value.is_none());
    assert_eq!(live.state[0].version, 2);
    assert_eq!(
        Host::default().commit(&mut live, "trail.accept", &[&pending], &create),
        Err("stale read")
    );
    live.trigger.id = "new-acceptance".into();
    live.state[0].enrolment = Some("new-enrolment".into());
    let fresh = Quests::handle(live.clone()).unwrap();
    assert_eq!(fresh.changes[0].expected, 2);
    apply(&mut live, &fresh);
    assert_eq!(live.state[0].version, 3);
}
