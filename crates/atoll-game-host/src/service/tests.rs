use super::*;
use serde_json::{Value, json};

fn read() -> Delivery {
    Delivery {
        function: "participation".into(),
        arguments: json!({"quest": "selected"}).to_string(),
        trigger: Event {
            id: "read".into(),
            kind: "trail.participation".into(),
            version: 1,
            source: "operation".into(),
            subject: String::new(),
            occurred_at: 1,
            proof: None,
            body: "{}".into(),
        },
        caller: Caller {
            kind: CallerKind::Staff,
            id: "reader".into(),
        },
        accounts: Vec::new(),
        facts: Vec::new(),
        definitions: Vec::new(),
        state: vec![Snapshot {
            handle: "row".into(),
            read: "progress".into(),
            key: json!({"quest": "selected", "player": "opaque"}).to_string(),
            entry: Some("selected".into()),
            enrolment: Some("first".into()),
            kind: "trail.progress".into(),
            schema: 1,
            version: 2,
            value: Some(json!({"step": "win", "status": "active"}).to_string()),
        }],
        next_cursor: Some("next".into()),
    }
}

#[test]
fn the_checked_service_runs_with_only_the_supplied_page() -> Result<(), Box<dyn std::error::Error>>
{
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/parts/beacon-quests/components/quests.wasm"),
    )?;
    let sandbox = Sandbox::new()?;
    let mut budget = sandbox.recipe();
    let mut input = read();
    let first = budget.handle(&bytes, &input)?;
    assert!(first.changes.is_empty() && first.effects.is_empty());
    assert_eq!(
        serde_json::from_str::<Value>(&first.output)?,
        json!({"active": 1, "completed": 0, "next_cursor": "next",
               "steps": [{"step": "win", "waiting": 1, "abandoned": 0}]})
    );
    let remaining = budget.remaining.fuel;
    input.state.clear();
    input.next_cursor = None;
    let second = budget.handle(&bytes, &input)?;
    assert_eq!(
        serde_json::from_str::<Value>(&second.output)?,
        json!({"active": 0, "completed": 0, "next_cursor": null, "steps": []})
    );
    assert_eq!(budget.compiled.len(), 1);
    assert!(budget.remaining.fuel < remaining);

    // Every instantiation draws on the same budget, even with cached code.
    budget.remaining.fuel = 1;
    assert_eq!(budget.handle(&bytes, &input), Err(ServiceError::Limit));
    Ok(())
}

#[test]
fn a_check_compiles_ahead_of_the_first_call_and_does_not_wait_forever()
-> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/parts/beacon-quests/components/quests.wasm"),
    )?;
    let digest = *blake3::hash(&bytes).as_bytes();
    let sandbox = Sandbox::new()?;
    let long = Duration::from_secs(300);
    let slow = sandbox.check(&bytes, Duration::ZERO);
    assert_eq!(slow, Err(ServiceError::Slow));
    let kept = || sandbox.recent().find(&digest, Instant::now());
    assert!(kept().is_none());
    let broken = sandbox.check(b"no component", long);
    assert_eq!(broken, Err(ServiceError::Component));

    // The calls after it take the same code, until nobody needs it.
    sandbox.check(&bytes, long)?;
    let code = kept().ok_or("nothing was kept")?;
    for _ in 0..2 {
        let mut budget = sandbox.recipe();
        budget.handle(&bytes, &read())?;
        assert!(Arc::ptr_eq(&budget.compiled[&digest], &code));
    }
    sandbox.forget();
    assert!(kept().is_some());
    sandbox
        .recent()
        .forget(Instant::now() + Duration::from_secs(600));
    assert!(kept().is_none());
    Ok(())
}

#[test]
fn invalid_reads_fail_before_compilation() -> Result<(), ServiceError> {
    let sandbox = Sandbox::new()?;
    let mut input = read();
    input.trigger.proof = Some(Evidence {
        kind: "opaque".into(),
        version: 1,
        body: "invalid".into(),
    });
    assert_eq!(sandbox.handle(&[], &input), Err(ServiceError::Input));
    input.trigger.proof = None;
    input.state = vec![input.state[0].clone(); 257];
    assert_eq!(sandbox.handle(&[], &input), Err(ServiceError::Limit));
    input.state.clear();
    input.next_cursor = Some("x".repeat(1 << 20));
    assert_eq!(sandbox.handle(&[], &input), Err(ServiceError::Limit));
    input.next_cursor = None;
    assert_eq!(sandbox.handle(&[], &input), Err(ServiceError::Component));
    Ok(())
}

#[test]
fn proposals_share_the_effect_limit_and_check_nested_json() -> Result<(), ServiceError> {
    let mut remaining = bounds::Remaining::default();
    let mut proposal = Proposal {
        output: "null".into(),
        changes: vec![],
        effects: vec![Effect::Notify("saved".into()); Budget::default().effects_per_callback],
    };
    remaining.output(&proposal)?;
    proposal.effects.clear();
    proposal.changes.push(Change {
        handle: "one".into(),
        expected: 0,
        value: None,
    });
    assert_eq!(remaining.output(&proposal), Err(ServiceError::Limit));

    proposal.effects.push(Effect::Wake(Wake {
        name: "closing".into(),
        at: Some(50),
        body: "last round".into(),
    }));
    bounds::Remaining::default().output(&proposal)?;
    proposal.effects.push(Effect::Publish(Publication {
        kind: "demo.done".into(),
        version: 1,
        body: "{".into(),
    }));
    assert_eq!(
        bounds::Remaining::default().output(&proposal),
        Err(ServiceError::Output)
    );
    Ok(())
}
