//! Command dispatch and image output.

mod args;
pub(super) mod banner;
mod blocks;
mod contact;
mod convert;
#[path = "../../../build/png.rs"]
mod picture;
mod render;

pub(super) use convert::ink;
use picture::Image;
pub(super) use render::preview;
use std::{
    error::Error,
    fs::{self, File},
    io::BufWriter,
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str =
    "look SCENE | all | blocks  [--at 0,0.5,1] [--size 480x270,195x422] [--out FILE.png]
  --size hero,half,small    Page frames at 400x190, 200x150 and 130x110
  blocks --at 0,0.5,1       Compare daylight, sunset and moonlight
  --time 3 --film 12 --every 0.12   Start at 3s, then sample 12 frames 0.12s apart
  --side left|right|top|bottom|middle  --words   Outline the space for the heading
  --say game=1,rule=2  --pointer x,y  --tap x,y  --calm   Set scene inputs
  --raw   Actual pixels, no labels    --grey   Inspect brightness only
  --scale 3 --cols 4   Override contact sheet enlargement and column count
look banner [--out FILE.png] [--time 0] [--film 64 --every 0.1 --raw]
look social [--out FILE.png] [--size 1280x640 or 1200x630]
look sheet DIR [--out FILE.png] [--scale 3]   Label the PNG files in a folder
look ink IN.png OUT.png [--size 96x64] [--key ff00ff] [--crop x,y,w,h] [--trim]
  --box   Average covered area instead of nearest pixels   --keep-dots   Skip cleanup
Scenes: title raise arena workshop map tern deep chart dawn folk";

fn help(args: &[String]) -> bool {
    if args.is_empty()
        || args
            .iter()
            .any(|a| matches!(a.as_str(), "-h" | "--help" | "help"))
    {
        println!("{HELP}");
        return true;
    }
    false
}

fn write(path: &Path, image: &Image) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(path)?),
        image.width.try_into()?,
        image.height.try_into()?,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(image.pixels.as_flattened())?;
    writer.finish()?;
    println!("{}  {}x{}", path.display(), image.width, image.height);
    Ok(())
}

pub(super) fn sheet(args: &[String]) -> Result<()> {
    if help(args) {
        return Ok(());
    }
    let options = args::Options::read(&args[1..])?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&args[0])? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
            && path.is_file()
            && path != options.out
        {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Err(format!("{}: no PNG files", args[0]).into());
    }
    files.sort();
    let mut sheet = contact::Sheet::default();
    for file in files {
        let image = picture::read(&file)?;
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        sheet.push(format!("{name}  {}x{}", image.width, image.height), image);
    }
    sheet.save(&options, true)
}
