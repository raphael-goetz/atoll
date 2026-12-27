//! Content published through the public operations reaches the server
//! list of a running installation, without a restart or a manual grant.

use super::*;

/// Stated limit from a publication to the next answer that shows it.
const LIVE: Duration = Duration::from_secs(10);

async fn read(client: &Client, name: &str, input: Value) -> Result<Value> {
    Ok(client
        .read::<Value>(name, &input)
        .await
        .with_context(|| format!("reading {name}"))?
        .output)
}

async fn draft(staff: &Client, environment: &str) -> Result<Value> {
    let input = json!({"environment": environment, "name": "Live content"});
    Ok(change(staff, "kraken.draft.create", input).await?["draft_id"].clone())
}

/// Validate, approve and publish everything saved in this draft.
async fn publish(staff: &Client, draft: &Value, expected: u64) -> Result<Value> {
    let input = json!({"draft_id": draft, "expected": expected});
    read(staff, "kraken.draft.validate", input.clone()).await?;
    let request = change(staff, "kraken.review.request", input).await?;
    commit(staff, draft, &request).await
}

async fn commit(staff: &Client, draft: &Value, request: &Value) -> Result<Value> {
    let candidate = json!({"draft_id": draft, "candidate": request["candidate"]});
    change(staff, "kraken.review.approve", candidate.clone()).await?;
    change(staff, "kraken.release.publish", candidate).await
}

async fn create(
    staff: &Client,
    environment: &str,
    key: &str,
    schema: &str,
    payload: Value,
) -> Result<(Value, Value)> {
    let draft = draft(staff, environment).await?;
    let input = json!({
        "draft_id": draft, "expected": 0, "key": key,
        "schema": schema, "version": 1, "payload": payload
    });
    let added = change(staff, "kraken.draft.add", input)
        .await
        .with_context(|| format!("adding {schema}"))?;
    let release = publish(staff, &draft, 1)
        .await
        .with_context(|| format!("publishing {schema}"))?;
    Ok((added["entry_id"].clone(), release))
}

async fn patch(
    staff: &Client,
    environment: &str,
    id: &Value,
    path: &str,
    value: Value,
) -> Result<Value> {
    let draft = draft(staff, environment).await?;
    let edits = json!([{"path": path, "value": value}]);
    let input = json!({"draft_id": draft, "expected": 0, "id": id, "edits": edits});
    change(staff, "kraken.draft.patch", input).await?;
    publish(staff, &draft, 1).await
}

async fn restore(staff: &Client, release: &Value) -> Result<Value> {
    let input = json!({"release_id": release});
    let transfer = change(staff, "kraken.release.restore", input).await?;
    commit(staff, &transfer["draft_id"], &transfer).await
}

fn line(text: &str) -> Value {
    json!({"translations": {}, "packaged": text})
}

fn locales() -> Value {
    json!({"network_default": "en", "required": []})
}

fn motd(text: &str) -> Value {
    json!({"locales": locales(), "refresh_ticks": 20,
           "lines": [line(text), line("<online:int> online")]})
}

/// Ping until the server list shows the text.
async fn shows(ready: &Ready, text: &str) -> Result<atoll_wire::Status> {
    let started = Instant::now();
    loop {
        let status = atoll_wire::ping(ready.public).await?;
        if status.motd.contains(text) {
            println!("{text:?} after {:?}", started.elapsed());
            return Ok(status);
        }
        ensure!(started.elapsed() < LIVE, "still shows {:?}", status.motd);
        sleep(Duration::from_millis(100)).await;
    }
}

/// Wait for the proxy to report this release.
async fn runs(staff: &Client, release: &Value) -> Result<Value> {
    let started = Instant::now();
    loop {
        let rows = read(staff, "kraken.consumer.list", json!({"environment": "dev"})).await?;
        let row = rows["items"].as_array().and_then(|rows| {
            rows.iter()
                .find(|row| {
                    row["consumer"]
                        .as_str()
                        .is_some_and(|name| name.starts_with("proxy."))
                })
                .cloned()
        });
        match row {
            Some(row) if row["active_release"] == *release => return Ok(row),
            _ => ensure!(started.elapsed() < LIVE, "consumers: {rows}"),
        }
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_published_motd_shows_in_the_server_list_without_a_restart() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    let configured = atoll_wire::ping(ready.public).await?;

    let (entry, first) = create(
        &staff,
        "dev",
        "network:motd",
        "atoll.motd",
        motd("First light"),
    )
    .await?;
    let status = shows(&ready, "First light").await?;
    ensure!(status.motd.contains("0 online"));
    ensure!(status.max_players == configured.max_players);
    runs(&staff, &first["release_id"]).await?;

    let second = patch(
        &staff,
        "dev",
        &entry,
        "/lines/0/packaged",
        json!("Second wind"),
    )
    .await?;
    shows(&ready, "Second wind").await?;
    runs(&staff, &second["release_id"]).await?;

    let restored = restore(&staff, &first["release_id"]).await?;
    shows(&ready, "First light").await?;
    runs(&staff, &restored["release_id"]).await?;

    // A promotion moves the same content into the environment that players see.
    let staged = {
        let draft = draft(&staff, "staging").await?;
        let input = json!({
            "draft_id": draft, "expected": 0, "key": "network:event",
            "schema": "atoll.motd", "version": 1, "payload": motd("Harbor festival")
        });
        change(&staff, "kraken.draft.add", input).await?;
        publish(&staff, &draft, 1).await?
    };
    sleep(Duration::from_secs(1)).await;
    ensure!(
        atoll_wire::ping(ready.public)
            .await?
            .motd
            .contains("First light")
    );
    let input = json!({"release_id": staged["release_id"], "environment": "dev"});
    let transfer = change(&staff, "kraken.release.promote", input).await?;
    let promoted = commit(&staff, &transfer["draft_id"], &transfer).await?;
    shows(&ready, "Harbor festival").await?;
    runs(&staff, &promoted["release_id"]).await?;

    // The bootstrapped owner reads the evidence of these changes.
    let audit = read(&staff, "kraken.history.audit", json!({"limit": 5})).await?;
    ensure!(
        audit["items"]
            .as_array()
            .is_some_and(|rows| rows.len() == 5),
        "{audit}"
    );

    // Without a network every Kraken operation says what is missing.
    let error = owner
        .read::<Value>("kraken.environment.get", &json!({"environment": "dev"}))
        .await
        .err()
        .context("a call without a network was accepted")?;
    ensure!(
        error.message.starts_with("Select a network") && error.message.contains("X-Atoll-Scope"),
        "{error:?}"
    );
    network.shutdown().await?;

    // The proxy shows the release again after a restart.
    let (network, ready) = Network::start(data.path(), true).await?;
    shows(&ready, "Harbor festival").await?;
    network.shutdown().await
}

/// A square picture of one colour.
fn png(side: u32, colour: [u8; 4]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side, side);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&colour.repeat((side * side) as usize))?;
    writer.finish()?;
    Ok(bytes)
}

/// A Blockbench project with one bone and the texture `port:textures/shell.png`.
fn crab() -> Result<Vec<u8>> {
    let side = json!({"texture": 0, "uv": [0, 0, 16, 16]});
    Ok(serde_json::to_vec(&json!({
        "meta": {"format_version": "5.0"}, "resolution": {"width": 16, "height": 16},
        "textures": [{"id": "shell", "name": "shell.png", "relative_path": "textures/shell.png"}],
        "outliner": [{"uuid": "body", "name": "body", "origin": [0, 0, 0], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "from": [-4, 0, -4], "to": [4, 8, 4],
                      "faces": {"north": side, "south": side}}],
    }))?)
}

#[tokio::test]
async fn a_new_network_publishes_every_built_in_type_at_once() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let listed = read(&staff, "kraken.schema.list", json!({"limit": 32})).await?;
    ensure!(
        listed["next_cursor"].is_null(),
        "more types than one page: {listed}"
    );
    // A new network has each type in its current version only.
    let types: std::collections::BTreeMap<String, u64> = listed["items"]
        .as_array()
        .context("missing schema list")?
        .iter()
        .filter_map(|row| Some((row["schema"].as_str()?.to_owned(), row["version"].as_u64()?)))
        .collect();
    let again = change(&staff, "kraken.schema.install_builtins", json!({})).await?;
    ensure!(again["added"] == json!([]), "{again}");

    let skin = png(64, [180; 4])?;
    let shell = png(16, [90; 4])?;
    let plain = br#"{"parent":"minecraft:block/stone"}"#;
    let mut files = std::collections::BTreeMap::new();
    for (path, used_as, bytes) in [
        ("port:models/token.json", "model", plain.to_vec()),
        ("port:models/bench.json", "model", plain.to_vec()),
        ("port:models/marker.json", "model", plain.to_vec()),
        ("port:textures/shell.png", "texture", shell),
        ("port:crab.bbmodel", "blockbench", crab()?),
        (
            "port:sounds/bell.ogg",
            "sound",
            include_bytes!("../../../atoll-pack/tests/fixtures/short.ogg").to_vec(),
        ),
        ("hub:skins/guide.png", "texture", skin),
    ] {
        let file = register(&staff, path, used_as, bytes)
            .await
            .with_context(|| format!("registering {path}"))?;
        files.insert(path, json!({"path": path, "hash": file["hash"]}));
    }
    let asset = |path: &str| files[path].clone();
    // One draft holds everything, and references name entries of that draft.
    let draft = draft(&staff, "dev").await?;
    let staged = std::cell::Cell::new(0_u64);
    let add = async |key: &str, schema: &str, payload: Value| -> Result<Value> {
        let version = types
            .get(schema)
            .with_context(|| format!("{schema} is not installed"))?;
        let input = json!({
            "draft_id": draft, "expected": staged.get(), "key": key,
            "schema": schema, "version": version, "payload": payload
        });
        let added = change(&staff, "kraken.draft.add", input)
            .await
            .with_context(|| format!("adding {schema}"))?;
        staged.set(staged.get() + 1);
        Ok(added["entry_id"].clone())
    };
    let text = json!({"locales": locales(), "placeholders": {"player": "text"},
                      "text": line("Welcome <player>")});
    let message = add("hub:greeting", "atoll.message", text).await?;
    let sidebar = json!({"locales": locales(), "refresh_ticks": 20, "title": line("Harbor"),
                         "lines": [{"text": line("<online:int> online")}]});
    add("hub:board", "atoll.sidebar", sidebar).await?;
    let tabs = json!({"locales": locales(), "refresh_ticks": 20, "header": line("Harbor"),
                      "footer": line("<server>"), "name_format": line("<player>"),
                      "sorting_groups": []});
    add("hub:tabs", "atoll.tab_list", tabs).await?;
    add("network:motd", "atoll.motd", motd("Plain text")).await?;
    let list = json!({"locales": locales(), "refresh_ticks": 20, "normal": {
        "lines": [line("Harbor open"), line("Two islands")], "version": line("Atoll"),
        "players": {"online_binding": "online", "display_max": 77}
    }});
    add("network:list", "atoll.server_list", list).await?;
    let item = json!({"material": "minecraft:paper", "model": asset("port:models/token.json"),
                      "display_name": [{"text": "Harbor token"}]});
    let item = add("port:token", "atoll.item", item).await?;
    let bench = json!({"item": item, "shape": {
        "model": asset("port:models/bench.json"), "rotation": "cardinal",
        "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [0.5, 1, 0.5]}]}});
    add("port:bench", "atoll.furniture", bench).await?;
    let block = json!({"model": asset("port:models/marker.json"), "carrier": "note_block",
                       "collision": "full", "hardness": 2.5, "fallback": "minecraft:stone"});
    add("port:marker", "atoll.block", block).await?;
    let font = json!({"glyphs": {"back": {"kind": "space", "advance": -4}}});
    let font = add("port:signs", "atoll.font", font).await?;
    let hud = json!({"surface": "action_bar", "width": 100, "elements": [{
    "anchor": "center", "x": 0, "parts": [
        {"kind": "icon", "glyph": {"font": font, "glyph": "back"}},
        {"kind": "text", "packaged": "Hello", "translations": {}}
    ]}]});
    add("port:hello", "atoll.hud", hud).await?;
    let rig = json!({"model": asset("port:crab.bbmodel")});
    let rig = add("port:crab_rig", "atoll.rig", rig).await?;
    let mob = json!({"model": rig, "hitboxes": [],
                     "stats": {"max_health": 20, "movement_speed": 0.25, "attack_damage": 2}});
    add("port:crab", "atoll.mob", mob).await?;
    let sound = json!({"variants": [{"source": {"kind": "file",
        "asset": asset("port:sounds/bell.ogg")}}]});
    let sound = add("port:bell", "atoll.sound", sound).await?;
    let scene = json!({"duration_ticks": 40, "cancellation": "skippable", "tracks": [
        {"kind": "sound", "cues": [{"tick": 0, "value": sound}]},
        {"kind": "text", "cues": [{"tick": 10, "value": [{"text": "Welcome ashore"}]}]}
    ]});
    add("port:arrival", "atoll.scene", scene).await?;
    let emitter = json!({"sound": sound, "area": {"kind": "everywhere"},
        "place": {"kind": "template", "template": atoll_types::TemplateId::generate()}});
    add("port:harbor", "atoll.sound_emitter", emitter).await?;
    let kit = json!({"inventory_slots": 9, "entries": [{
        "id": "kitentry_01J00000000000000000000001", "slot": 0, "item": item, "quantity": 1}]});
    add("arena:starter", "atoll.kit", kit).await?;
    let reward = json!({"grants": [
        {"kind": "currency", "currency": "arena:tokens", "amount": 50}]});
    add("arena:prize", "atoll.reward", reward).await?;
    let settings = json!({"routes": {}, "events": {}, "flags": {"spectating": {
        "starts_at": "2027-01-02T10:00:00Z", "rule": {"kind": "boolean", "enabled": true}}},
        "maintenance": {"message": message, "allowed_roles": ["operator"],
            "starts_at": "2027-01-02T09:00:00Z", "ends_at": "2027-01-02T10:00:00Z"}});
    add("network:settings", "atoll.network_settings", settings).await?;
    let menu = json!({"locales": locales(), "pages": [{"title": line("Travel"), "rows": 1,
        "slots": [{"index": 4, "item": item, "label": line("Token")}]}]});
    let menu = add("hub:travel", "atoll.menu", menu).await?;
    let place =
        |position: [i32; 3]| json!({"place": {"kind": "map", "map": "duel"}, "position": position});
    let npc = json!({"locales": locales(), "name": line("Guide"),
        "skin": asset("hub:skins/guide.png"), "placements": [place([0, 64, 0])],
        "dialogue": [{"id": "welcome", "text": line("Hello"), "choices": [
            {"label": line("Travel"), "action": {"kind": "open_menu", "menu": menu}}]}]});
    add("hub:guide", "atoll.npc", npc).await?;
    let sign = json!({"locales": locales(), "lines": [line("Harbor"), line("Click to travel")],
        "placements": [place([2, 64, 0])], "on_click": {"kind": "open_menu", "menu": menu}});
    add("hub:sign", "atoll.hologram", sign).await?;

    self::publish(&staff, &draft, staged.get()).await?;

    // The full server list entry replaces the plain text.
    let status = shows(&ready, "Harbor open").await?;
    ensure!(status.max_players == 77 && status.version == "Atoll");
    let mut published = std::collections::BTreeSet::new();
    let mut cursor = Value::Null;
    loop {
        let input = json!({"limit": 32, "cursor": cursor});
        let page = read(&staff, "kraken.entry.search", input).await?;
        for row in page["items"].as_array().context("missing entries")? {
            published.extend(row["schema"].as_str().map(String::from));
        }
        cursor = page["next_cursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    // A map comes from a published world only, and a game needs a map.
    let missing: Vec<_> = types
        .keys()
        .filter(|schema| !published.contains(*schema))
        .collect();
    ensure!(
        missing == ["atoll.game", "atoll.map"],
        "not published: {missing:?}"
    );
    network.shutdown().await
}

async fn completed(staff: &Client, environment: &str) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let input = json!({"environment": environment});
            let state = read(staff, "kraken.rollout.get", input).await?;
            if !state["completed"].is_null() {
                return Ok(state);
            }
            sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .context("waiting for the guarded rollout to end")?
}

#[tokio::test]
async fn a_deployment_environment_takes_content_and_a_gate_there_ends_by_itself() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    let unknown = staff
        .read::<Value>("kraken.environment.get", &json!({"environment": "event"}))
        .await
        .err()
        .context("an unknown environment was accepted")?;
    ensure!(
        unknown.message.contains("dev, production, staging"),
        "{unknown:?}"
    );
    let input = json!({"network_id": ready.network_id, "name": "event"});
    change(&owner, "environment.create", input).await?;
    let settings = read(
        &staff,
        "kraken.environment.get",
        json!({"environment": "event"}),
    )
    .await?;
    let version = settings["settings_version"]
        .as_u64()
        .context("missing settings version")?;
    let (entry, _) = create(
        &staff,
        "event",
        "network:motd",
        "atoll.motd",
        motd("Festival"),
    )
    .await?;

    // Guard the next release for a group that nobody runs.
    let draft_id = draft(&staff, "event").await?;
    let edits = json!([{"path": "/lines/0/packaged", "value": "Festival day two"}]);
    let input = json!({"draft_id": draft_id, "expected": 0, "id": entry, "edits": edits});
    change(&staff, "kraken.draft.patch", input).await?;
    let input = json!({"draft_id": draft_id, "expected": 1});
    let request = change(&staff, "kraken.review.request", input).await?;
    let candidate = json!({"draft_id": draft_id, "candidate": request["candidate"]});
    change(&staff, "kraken.review.approve", candidate.clone()).await?;
    let plan = json!({"generation": 2, "groups": ["canary"], "reject_at": 1});
    let input = json!({"environment": "event", "candidate": request["candidate"], "plan": plan});
    change(&staff, "kraken.rollout.schedule", input).await?;
    change(&staff, "kraken.release.publish", candidate).await?;
    let open = read(
        &staff,
        "kraken.rollout.get",
        json!({"environment": "event"}),
    )
    .await?;
    ensure!(
        open["completion"] == "no_consumer" && open["completes_at"].is_string(),
        "{open}"
    );
    let ended = completed(&staff, "event").await?;
    ensure!(
        ended["completed"]["reason"] == "no_consumer"
            && ended["completed"]["restored"].is_string()
            && ended["generation"] == 3
            && ended["plan"].is_null(),
        "{ended}"
    );
    patch(
        &staff,
        "event",
        &entry,
        "/lines/0/packaged",
        json!("Festival day three"),
    )
    .await?;

    // The review policy is an operation as well, and it is enforced.
    let input = json!({"environment": "event", "expected_version": version,
                       "required_approvals": 1, "exclude_author": true});
    let changed = change(&staff, "kraken.environment.configure", input).await?;
    ensure!(changed["settings"]["review"]["required_approvals"] == 1);
    let alone = patch(
        &staff,
        "event",
        &entry,
        "/lines/0/packaged",
        json!("Festival day four"),
    )
    .await
    .err()
    .context("published without a second person")?;
    ensure!(
        format!("{alone:#}").contains("an independent reviewer must approve"),
        "{alone:#}"
    );

    // A content environment that becomes live gets its review rule at once.
    let input = json!({"network_id": ready.network_id, "name": "staging", "production": true});
    change(&owner, "environment.create", input).await?;
    let staging = read(
        &staff,
        "kraken.environment.get",
        json!({"environment": "staging"}),
    )
    .await?;
    ensure!(
        staging["settings"]["review"]["required_approvals"] == 1,
        "{staging}"
    );
    network.shutdown().await
}
