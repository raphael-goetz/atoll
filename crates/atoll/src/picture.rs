//! Draw one private PNG on the computer that holds the world and client.
//! A picture is never an upload or a way to send the client to a server.

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use atoll_auth::Authenticator;
use atoll_mapgen::{Picture, PictureCamera, RenderConfig, VanillaSource};
use atoll_ops::{Call, Context, PrincipalKind, Registry};
use atoll_store::{BlobId, Store};
use atoll_types::{ApiError, ErrorCode, NetworkId, Scope};
use atoll_world::{MapId, MapStore};
use clap::{Arg, ArgGroup, ArgMatches, Command, arg, value_parser};
use serde_json::{Value, json};

use crate::{bootstrap, invalid, session::Saved};

pub(super) fn command() -> Command {
    Command::new("picture")
        .about("Draw a private PNG with the blocks from your Minecraft Java client")
        .after_help("For a saved map, run atoll auth login, then stop Atoll. The command checks your saved staff session and access to the whole map. For a world ZIP or a closed world folder, no installation is needed. Keep the picture private.")
        .arg(arg!(--world <PATH> "World ZIP or closed Java world folder").value_parser(value_parser!(PathBuf)))
        .arg(arg!(--map <ID> "Saved map ID from map.list").value_parser(value_parser!(MapId)))
        .group(ArgGroup::new("source").args(["world", "map"]).required(true))
        .arg(arg!(--network <ID> "Network that owns the saved map").requires("map").value_parser(value_parser!(NetworkId)))
        .arg(arg!(--branch <NAME> "Saved branch (defaults to main)").requires("map"))
        .arg(bootstrap::data_dir().requires("map"))
        .arg(arg!(--client <JAR> "Your matching Minecraft Java client archive").required(true).value_parser(value_parser!(PathBuf)))
        .arg(arg!(--output <PNG> "New PNG file, never overwritten").required(true).value_parser(value_parser!(PathBuf)))
        .arg(arg!(--dimension <ID> "World dimension").default_value("minecraft:overworld"))
        .arg(arg!(--corner "Look in from above a corner (default)").conflicts_with("eye"))
        .arg(Arg::new("eye").long("eye").value_names(["X", "Y", "Z"]).num_args(3)
            .value_parser(value_parser!(f64)).allow_negative_numbers(true)
            .help("Eye position in blocks, including eye height"))
        .arg(arg!(--yaw <DEGREES> "0 looks south, 90 west (default 0)").requires("eye").allow_negative_numbers(true).value_parser(value_parser!(f32)))
        .arg(arg!(--pitch <DEGREES> "Positive looks down, negative up (default 0)").requires("eye").allow_negative_numbers(true).value_parser(value_parser!(f32)))
        .arg(arg!(--fov <DEGREES> "Vertical field of view").default_value("70").value_parser(value_parser!(f32)))
        .arg(arg!(--width <PIXELS> "Picture width").default_value("1280").value_parser(value_parser!(u32)))
        .arg(arg!(--height <PIXELS> "Picture height").default_value("720").value_parser(value_parser!(u32)))
        .arg(arg!(--day "Use daylight (default)").conflicts_with("night"))
        .arg(arg!(--night "Use moonlight and light from blocks"))
}

fn view(args: &ArgMatches) -> Result<Picture, ApiError> {
    let camera = match args.get_many::<f64>("eye") {
        None => PictureCamera::Corner,
        Some(values) => PictureCamera::Position {
            eye: values
                .copied()
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| invalid("Give all three coordinates after --eye"))?,
            yaw: args.get_one::<f32>("yaw").copied().unwrap_or_default(),
            pitch: args.get_one::<f32>("pitch").copied().unwrap_or_default(),
        },
    };
    Ok(Picture {
        camera,
        width: *args
            .get_one("width")
            .ok_or_else(|| invalid("Specify --width"))?,
        height: *args
            .get_one("height")
            .ok_or_else(|| invalid("Specify --height"))?,
        fov: *args
            .get_one("fov")
            .ok_or_else(|| invalid("Specify --fov"))?,
        dimension: args
            .get_one::<String>("dimension")
            .cloned()
            .ok_or_else(|| invalid("Specify --dimension"))?,
        night: args.get_flag("night"),
    })
}

// Hold the exclusive store lock from the authorization check through drawing.
// Use the normal registry read so restricted regions and read audits still apply.
fn sign_in(args: &ArgMatches) -> Result<(Store, Context), ApiError> {
    let login = || {
        ApiError::new(
            ErrorCode::Unauthorized,
            "Sign in with atoll auth login on this installation, then stop Atoll before drawing a saved map",
        )
    };
    if ["ATOLL_TOKEN", "ATOLL_SESSION"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
    {
        return Err(invalid(
            "Unset ATOLL_TOKEN and ATOLL_SESSION to use your saved staff sign-in",
        ));
    }
    let saved = Saved::load()?;
    let token = saved
        .current
        .as_deref()
        .and_then(|server| saved.token(server))
        .ok_or_else(login)?;
    if !bootstrap::directory(args)?
        .join(atoll_store::DATABASE)
        .is_file()
    {
        return Err(invalid("No Atoll installation here. Check --data-dir"));
    }
    let store = bootstrap::open_store(args)?;
    let auth = Authenticator::new(store.clone());
    let scope = args
        .get_one::<NetworkId>("network")
        .copied()
        .map(Scope::Network);
    let principal = auth.authenticate(token, PrincipalKind::Staff, scope)?;
    Ok((store, auth.context(principal)))
}

fn stopped(_: tokio::task::JoinError) -> ApiError {
    ApiError::new(ErrorCode::Internal, "The map picture worker stopped")
}

pub(super) async fn run(registry: &Registry, args: &ArgMatches) -> Result<Value, ApiError> {
    let saved = if let Some(map) = args.get_one::<MapId>("map") {
        let local = args.clone();
        let (store, ctx) = tokio::task::spawn_blocking(move || sign_in(&local))
            .await
            .map_err(stopped)??;
        let branch = args
            .get_one::<String>("branch")
            .map_or("main", String::as_str);
        let call = Call {
            input: json!({"map": map, "branch": branch}),
            ..Call::default()
        };
        let metadata = registry.dispatch(&ctx, "map.metadata", call).await?;
        let revision = metadata["revision"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "The saved map has no revision"))?;
        Some((store, revision))
    } else {
        None
    };
    let args = args.clone();
    tokio::task::spawn_blocking(move || draw(&args, saved))
        .await
        .map_err(stopped)?
}

fn draw(args: &ArgMatches, saved: Option<(Store, BlobId)>) -> Result<Value, ApiError> {
    let picture = view(args)?;
    let output = args
        .get_one::<PathBuf>("output")
        .ok_or_else(|| invalid("Specify --output"))?;
    let path = args
        .get_one::<PathBuf>("client")
        .ok_or_else(|| invalid("Specify --client"))?;
    let config = RenderConfig {
        vanilla: VanillaSource::Local { path: path.clone() },
        ..RenderConfig::default()
    };
    let scratch;
    let (store, revision) = if let Some(pair) = saved {
        pair
    } else {
        let path = args
            .get_one::<PathBuf>("world")
            .ok_or_else(|| invalid("Specify --world"))?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        scratch = builder.tempdir().map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "Cannot create a temporary map directory",
            )
        })?;
        let store = Store::open(scratch.path())?;
        let maps = MapStore::new(store.clone());
        let prepared = if path.is_dir() {
            maps.stage_directory(path)?
        } else if path.is_file() {
            maps.stage_zip(File::open(path).map_err(|_| invalid("Cannot read the world ZIP"))?)?
        } else {
            return Err(invalid(
                "Cannot find the world ZIP or folder. Check --world",
            ));
        };
        (store, prepared.id())
    };
    let result =
        atoll_mapgen::picture(&store, revision, &config, &picture).map_err(
            |error| match error {
                atoll_mapgen::Error::Budget => ApiError::new(
                    ErrorCode::RateLimited,
                    "The picture exceeds the render budget. Try a smaller picture or world",
                ),
                atoll_mapgen::Error::World(error) => error.into(),
                other => invalid(&format!("Cannot draw the map. {other}")),
            },
        )?;
    save(output, &result.png)?;
    Ok(
        json!({"width": picture.width, "height": picture.height, "bytes": result.png.len(), "revision": revision, "warnings": result.warnings}),
    )
}

// The destination only becomes visible once all bytes have reached disk.
// A second writer or an existing file (including the input) always wins.
fn save(output: &Path, png: &[u8]) -> Result<(), ApiError> {
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let failed = |error: io::Error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            ApiError::new(
                ErrorCode::Conflict,
                "The picture already exists. Choose a new --output file",
            )
        } else {
            ApiError::new(
                ErrorCode::Unavailable,
                "Cannot save the picture. Check the output directory and free space",
            )
        }
    };
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    file.write_all(png).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    file.persist_noclobber(output)
        .map_err(|e| failed(e.error))?;
    Ok(())
}
