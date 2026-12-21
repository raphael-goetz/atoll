//! A cached load excludes archive transfer and client rendering.

use atoll_pack::{compiler::Target, host::PackHost};
use atoll_proxy::packs::PackConfig;
use atoll_store::Store;
use atoll_types::PlayerId;
use atoll_wire::packs::Status;

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual 50-bot lobby join measurement with a required cached pack"]
async fn lobby_pack_join_latency() -> Result {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("catalog"))?;
    let release = packs::publish_base(&store, true)?;
    let host = PackHost::new(store);
    let delivery = host
        .get("test", release, Target::Java26_4_1)?
        .delivery(&Default::default());
    let [base] = delivery.packs.as_slice() else {
        return Err("benchmark requires one base pack".into());
    };

    lobby_burst::measure(
        "cached",
        Some(release.to_string()),
        |proxy| Ok(proxy.with_packs(PackConfig::new(host.clone(), "test", Default::default()))?),
        |name| BotOptions {
            pack_responses: vec![vec![Status::Loaded]],
            ..BotOptions::named(name)
        },
        |lobby, bot| {
            let BotEvent::PackPush {
                in_play: false,
                pack,
            } = bot.events().try_recv()?
            else {
                return Err("missing configuration offer".into());
            };
            assert!(pack.required && pack.url == base.url && pack.sha1 == base.sha1);
            let gate = lobby
                .pack_gate(PlayerId(bot.uuid()))
                .ok_or("missing backend gate")?;
            assert!(gate.base_usable(release));
            assert_eq!(gate.layers[0].uuid, pack.uuid);
            Ok(())
        },
    )
    .await
}
