//! Published font and HUD queries share the pack's scope and frozen registry.

use atoll_content::SCHEMA_VERSION;
use atoll_kraken::distribution::{ConsumerKind, Grant};
use atoll_ops::{AuditEvent, AuditSink, Call, Context, Principal, Registry, Risk, WriteServices};
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::PackHost,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, ReleaseId};
use serde_json::{Value, json};

struct ReadOnly;

impl AuditSink for ReadOnly {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        panic!("HUD previews must not commit a mutation")
    }
}

#[tokio::test]
async fn scoped_previews_return_the_published_metrics_and_localized_components()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let host = PackHost::new(store.clone());
    let release = ReleaseId::generate();
    let font = ContentId::generate();
    let hud = ContentId::generate();
    let content = serde_json::from_value(json!({"entries":[
        {"id":font,"key":"demo:offsets","schema_version":SCHEMA_VERSION,
         "definition":{"kind":"font","data":{"glyphs":{"back":{"kind":"space","advance":-3}}}}},
        {"id":hud,"key":"demo:welcome","schema_version":SCHEMA_VERSION,
         "definition":{"kind":"hud","data":{
             "surface":"action_bar","width":100,"elements":[
                 {"anchor":"center","x":0,"parts":[
                     {"kind":"icon","glyph":{"font":font,"glyph":"back"}},
                     {"kind":"text","packaged":"Hello <player>","translations":{"de":"Hallo <player>"}}
                 ]}
             ]
         }}}
    ]}))?;
    let target = Target::Java26_4_1;
    let pack = compile(&content, store.blobs(), CompileOptions::new(target))?;
    let character = pack.manifest.allocations.glyphs[&font]["back"];
    host.stage("local", release, &pack)?;

    let ops = Registry::standard()?;
    let reader = Context::new(Principal::new("reader", ["content.read"]))
        .with_service(WriteServices::new(store, ReadOnly));
    let call = async |ctx: &Context, name: &str, mut input: Value| {
        input["release"] = json!(release);
        ops.dispatch(
            &ctx.fresh(),
            name,
            Call {
                input,
                ..Call::default()
            },
        )
        .await
    };
    assert_eq!(
        call(&reader, "hud.list", json!({})).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    host.publish("local", release, target)?;
    let mut other = reader.fresh();
    other.principal.scope = "other".into();
    let projected = reader
        .fresh()
        .with_service(Grant::new("viewer", ConsumerKind::Studio, "dev"));
    let guest = Context::local();

    for (name, input) in [
        ("font.list", json!({})),
        ("font.get", json!({"id":font})),
        ("font.preview", json!({"id":font,"glyph":"back"})),
        ("hud.list", json!({})),
        ("hud.get", json!({"id":hud})),
        (
            "hud.preview",
            json!({"id":hud,"locale":"de","values":{"player":"Guest"}}),
        ),
    ] {
        let descriptor = ops.descriptor(name).unwrap();
        assert_eq!(descriptor.capability, "content.read");
        assert_eq!(descriptor.risk, Risk::Read);
        assert!(!descriptor.supports_plan);
        for (ctx, reason) in [
            (&other, ErrorCode::NotFound),
            (&projected, ErrorCode::Forbidden),
            (&guest, ErrorCode::Forbidden),
        ] {
            assert_eq!(
                call(ctx, name, input.clone()).await.unwrap_err().code,
                reason
            );
        }
    }

    assert_eq!(
        call(&reader, "font.list", json!({})).await?,
        json!([{"id":font,"key":"demo:offsets","glyph_count":1}])
    );
    let definition = call(&reader, "font.get", json!({"id":font})).await?;
    let glyph = call(&reader, "font.preview", json!({"id":font,"glyph":"back"})).await?;
    assert_eq!(glyph["metrics"], definition["glyphs"]["back"]);
    assert_eq!(glyph["metrics"]["advance"], -3);
    assert_eq!(glyph["metrics"]["character"], json!(character));
    assert!(glyph["component"].to_string().contains(character));
    assert_eq!(
        call(&reader, "hud.list", json!({})).await?,
        json!([{"id":hud,"key":"demo:welcome","surface":"action_bar","width":100}])
    );
    let definition = call(&reader, "hud.get", json!({"id":hud})).await?;
    assert_eq!(
        definition["hud"]["elements"][0]["parts"][1]["packaged"],
        "Hello <player>"
    );
    for (locale, text) in [("de_at", "Hallo"), ("en", "Hello")] {
        let preview = call(
            &reader,
            "hud.preview",
            json!({"id":hud,"locale":locale,"values":{"player":"<bold>"}}),
        )
        .await?;
        let component = preview["component"].to_string();
        assert!(component.contains(text));
        assert!(component.contains("<bold>"));
        assert!(component.contains(character));
        assert!(
            preview["runs"]
                .as_array()
                .is_some_and(|runs| !runs.is_empty())
        );
        assert_eq!(preview["width"], 100);
    }
    for (name, input, reason) in [
        ("font.get", json!({"id":hud}), ErrorCode::NotFound),
        (
            "font.preview",
            json!({"id":font,"glyph":"absent"}),
            ErrorCode::NotFound,
        ),
        ("hud.get", json!({"id":font}), ErrorCode::NotFound),
        (
            "hud.preview",
            json!({"id":font,"locale":"en"}),
            ErrorCode::NotFound,
        ),
        (
            "hud.preview",
            json!({"id":hud,"locale":"?","values":{"player":"Guest"}}),
            ErrorCode::InvalidInput,
        ),
        (
            "hud.preview",
            json!({"id":hud,"locale":"en","values":{"player":5}}),
            ErrorCode::InvalidInput,
        ),
        (
            "hud.preview",
            json!({"id":hud,"locale":"en","registry":"untrusted"}),
            ErrorCode::InvalidInput,
        ),
    ] {
        assert_eq!(call(&reader, name, input).await.unwrap_err().code, reason);
    }
    Ok(())
}
