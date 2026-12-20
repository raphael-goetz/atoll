//! Project the Studio DTCG groups in source order so design diffs stay local.

use std::{collections::BTreeSet, fmt::Write, fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

pub(super) fn run(dir: &Path, check: bool) -> Result<()> {
    let json = fs::read_to_string(dir.join("tokens.json")).context("reading design/tokens.json")?;
    let css = project(&serde_json::from_str(&json)?)?;
    let path = dir.join("tokens.css");
    if check {
        ensure!(
            fs::read_to_string(path).context("reading design/tokens.css")? == css,
            "design/tokens.css has drifted. Regenerate with cargo xtask tokens"
        );
    } else if fs::read_to_string(&path).as_deref().ok() != Some(&css) {
        fs::write(path, css).context("writing design/tokens.css")?;
    }
    Ok(())
}

fn project(root: &Value) -> Result<String> {
    let mut css = String::from(
        "/* Atoll Studio · derived from tokens.json (DTCG 2025.10). Edit JSON first. */\n:root {\n",
    );
    let mut common = BTreeSet::new();
    for (name, group) in groups(root)? {
        if name != "theme" {
            if !common.is_empty() {
                css.push('\n');
            }
            emit(root, group, name, "", "", &mut common, &mut css)?;
        }
    }
    css.push_str("}\n");
    let mut keys = BTreeSet::new();
    for mode in ["dark", "light"] {
        css.push('\n');
        if mode == "dark" {
            css.push_str(":root, ");
        }
        let mut properties = format!("  color-scheme: {mode};\n");
        let mut current = common.clone();
        emit(
            root,
            &root["theme"][mode],
            "",
            "",
            mode,
            &mut current,
            &mut properties,
        )?;
        writeln!(css, "[data-theme=\"{mode}\"] {{\n{properties}}}")?;
        if mode == "dark" {
            keys = current;
        } else {
            ensure!(
                keys == current,
                "theme key mismatch: {:?}",
                keys.symmetric_difference(&current)
            );
            // Only an explicit System preference should follow the OS.
            css.push_str("\n@media (prefers-color-scheme: light) {\n  [data-theme=\"system\"],\n  :root:not([data-theme]):has(.ui-theme-picker[data-preference=\"system\"]) {\n");
            for property in properties.lines() {
                writeln!(css, "  {property}")?;
            }
            css.push_str("  }\n}\n");
        }
    }
    css.push_str("\n@media (prefers-reduced-motion: reduce) {\n  :root {\n");
    for (name, _) in groups(&root["motion"])? {
        if name != "none" {
            writeln!(css, "    --motion-{name}: var(--motion-none);")?;
        }
    }
    css.push_str("  }\n}\n");
    // The standalone specimen and the inline Dioxus sheet share these URLs.
    // The Studio packager replaces them with immutable, same-origin names.
    for (role, directory, weight) in [
        ("display", "jersey10", "400"),
        ("pixel", "tiny5", "400"),
        ("body", "notosans", "100 900"),
        ("mono", "notosansmono", "100 900"),
    ] {
        let family = root["font"][role]["$value"][0]
            .as_str()
            .context("missing web font family")?;
        writeln!(
            css,
            "\n@font-face {{\n  font-family: \"{family}\";\n  src: url(\"fonts/{directory}/{directory}.woff2\") format(\"woff2\");\n  font-weight: {weight};\n  font-style: normal;\n  font-display: swap;\n}}"
        )?;
    }
    Ok(css)
}

fn groups(value: &Value) -> Result<impl Iterator<Item = (&String, &Value)>> {
    Ok(value
        .as_object()
        .context("expected token group")?
        .iter()
        .filter(|(k, _)| !k.starts_with('$')))
}

fn emit(
    root: &Value,
    node: &Value,
    path: &str,
    inherited: &str,
    mode: &str,
    keys: &mut BTreeSet<String>,
    css: &mut String,
) -> Result<()> {
    let kind = node["$type"].as_str().unwrap_or(inherited);
    let Some(value) = node.get("$value") else {
        for (name, child) in groups(node)? {
            let prefix = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}-{name}")
            };
            emit(root, child, &prefix, kind, mode, keys, css).with_context(|| prefix)?;
        }
        return Ok(());
    };
    ensure!(keys.insert(path.to_owned()), "duplicate CSS token --{path}");
    if kind == "typography" {
        let font = alias(root, &value["fontFamily"], mode)?.context("expected font alias")?;
        let tracking = path.replacen("type-", "tracking-", 1);
        ensure!(keys.insert(tracking.clone()), "duplicate tracking token");
        writeln!(
            css,
            "  --{path}: {} {}/{} {font};",
            number(&value["fontWeight"])?,
            dimension(&value["fontSize"])?,
            number(&value["lineHeight"])?
        )?;
        writeln!(
            css,
            "  --{tracking}: {};",
            dimension(&value["letterSpacing"])?
        )?;
    } else {
        let rendered = match alias(root, value, mode)? {
            Some(variable) => variable,
            None if kind == "gradient" => gradient(path, value)?,
            None if path == "shadow-pixel-text" => {
                ensure!(value["spread"]["value"] == 0, "text shadow cannot spread");
                format!(
                    "{} {} {} {}",
                    dimension(&value["offsetX"])?,
                    dimension(&value["offsetY"])?,
                    dimension(&value["blur"])?,
                    color(&value["color"])?
                )
            }
            None => literal(kind, value)?,
        };
        writeln!(css, "  --{path}: {rendered};")?;
    }
    Ok(())
}

// DTCG stores the stops. The surface determines their direction and shape.
fn gradient(path: &str, value: &Value) -> Result<String> {
    let shape = match path {
        "overlay-hero" => "linear-gradient(to bottom",
        "glow-footer" => "radial-gradient(ellipse at bottom",
        _ => bail!("unknown gradient geometry for {path}"),
    };
    let stops = value.as_array().context("missing gradient stops")?;
    ensure!(stops.len() >= 2, "expected at least two gradient stops");
    let mut css = shape.to_owned();
    let mut previous = 0.0;
    for stop in stops {
        let position = stop["position"].as_f64().context("missing position")?;
        ensure!(
            (previous..=1.0).contains(&position),
            "invalid gradient stop"
        );
        write!(css, ", {} {}%", color(&stop["color"])?, position * 100.0)?;
        previous = position;
    }
    css.push(')');
    Ok(css)
}

fn reference(v: &Value) -> Option<&str> {
    v.as_str()?.strip_prefix('{')?.strip_suffix('}')
}

// Follow even same-mode references for validation. Keep the first edge live in CSS.
fn alias(root: &Value, value: &Value, mode: &str) -> Result<Option<String>> {
    let Some(first) = reference(value) else {
        return Ok(None);
    };
    let mut seen = BTreeSet::new();
    let mut target = value;
    let mut kind = "";
    while let Some(path) = reference(target) {
        ensure!(seen.insert(path), "cyclic alias {path}");
        let mut node = root;
        for key in path.split('.') {
            node = node
                .get(key)
                .with_context(|| format!("unknown alias {path}"))?;
            if let Some(t) = node["$type"].as_str() {
                kind = t;
            }
        }
        target = node.get("$value").context("alias points to a group")?;
    }
    let name = if let Some(themed) = first.strip_prefix("theme.") {
        let (other, name) = themed.split_once('.').context("missing mode")?;
        if other != mode {
            return literal(kind, target).map(Some);
        }
        name
    } else {
        first
    };
    Ok(Some(format!("var(--{})", name.replace('.', "-"))))
}

fn number(value: &Value) -> Result<String> {
    Ok(value.as_f64().context("expected number")?.to_string())
}

fn dimension(v: &Value) -> Result<String> {
    if v["value"] == 0 && v["unit"] == "px" {
        return Ok("0".to_owned());
    }
    Ok(format!(
        "{}{}",
        number(&v["value"])?,
        v["unit"].as_str().context("missing unit")?
    ))
}

fn channels(v: &Value) -> Result<[u8; 3]> {
    ensure!(
        v["colorSpace"] == "srgb" && v["components"].as_array().is_some_and(|a| a.len() == 3),
        "expected sRGB"
    );
    let mut rgb = [0; 3];
    for (i, c) in rgb.iter_mut().enumerate() {
        let x = v["components"][i].as_f64().context("missing channel")?;
        ensure!((0.0..=1.0).contains(&x), "invalid sRGB channel");
        *c = (x * 255.0).round() as u8;
    }
    Ok(rgb)
}

fn color(v: &Value) -> Result<String> {
    let [r, g, b] = channels(v)?;
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    if let Some(h) = v.get("hex") {
        ensure!(
            h.as_str().is_some_and(|x| x.eq_ignore_ascii_case(&hex)),
            "hex and sRGB components disagree"
        );
    }
    if let Some(alpha) = v.get("alpha") {
        ensure!(
            alpha.as_f64().is_some_and(|a| (0.0..=1.0).contains(&a)),
            "invalid alpha"
        );
        return Ok(format!("rgb({r} {g} {b} / {})", number(alpha)?));
    }
    Ok(hex)
}

fn literal(kind: &str, v: &Value) -> Result<String> {
    match kind {
        "dimension" | "duration" => dimension(v),
        "number" => number(v),
        "color" => color(v),
        "shadow" if v["color"]["alpha"] == 0 => Ok("none".to_owned()),
        "shadow" => Ok(format!(
            "{} {} {} {} {}",
            dimension(&v["offsetX"])?,
            dimension(&v["offsetY"])?,
            dimension(&v["blur"])?,
            dimension(&v["spread"])?,
            color(&v["color"])?
        )),
        "fontFamily" => v
            .as_array()
            .context("expected font stack")?
            .iter()
            .map(|font| {
                let name = font.as_str().context("expected font family")?;
                Ok(match name {
                    "sans-serif" | "serif" | "monospace" | "system-ui" | "ui-monospace" => {
                        name.to_owned()
                    }
                    _ => font.to_string(),
                })
            })
            .collect::<Result<Vec<_>>>()
            .map(|names| names.join(", ")),
        "cubicBezier" => {
            let points = v.as_array().context("expected control points")?;
            ensure!(points.len() == 4, "expected four coordinates");
            Ok(format!(
                "cubic-bezier({})",
                points
                    .iter()
                    .map(number)
                    .collect::<Result<Vec<_>>>()?
                    .join(", ")
            ))
        }
        _ => bail!("unsupported token type {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Result<Value> {
        Ok(serde_json::from_str(include_str!(
            "../../design/tokens.json"
        ))?)
    }

    #[test]
    fn checked_in_projection_is_current() -> Result<()> {
        let design = Path::new(env!("CARGO_MANIFEST_DIR")).join("../design");
        run(&design, true)?;
        let css = fs::read_to_string(design.join("tokens.css"))?;
        assert_eq!(project(&source()?)?, css);
        assert!(css.contains(":root, [data-theme=\"dark\"] {\n  color-scheme: dark;"));
        assert!(!css.contains(":root:not([data-theme]) {"));
        let sheet = atoll_ui::stylesheet();
        assert!(sheet.starts_with(&css));
        assert_eq!(sheet.matches(&css).count(), 1);
        let light = css
            .split_once("[data-theme=\"light\"] {\n")
            .context("light palette")?
            .1;
        let (properties, rest) = light.split_once("}\n").context("end of light palette")?;
        let media = rest
            .split_once("@media (prefers-color-scheme: light) {\n  [data-theme=\"system\"],\n  :root:not([data-theme]):has(.ui-theme-picker[data-preference=\"system\"]) {\n")
            .context("automatic light palette")?
            .1;
        assert!(
            properties.lines().map(str::trim).eq(media
                .lines()
                .take_while(|line| line.trim() != "}")
                .map(str::trim))
        );
        Ok(())
    }

    #[test]
    fn check_rejects_drift_without_rewriting_the_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        fs::write(
            path.join("tokens.json"),
            include_str!("../../design/tokens.json"),
        )?;
        assert!(run(path, true).is_err());
        assert!(!path.join("tokens.css").exists());
        run(path, false)?;
        run(path, true)?;
        fs::write(path.join("tokens.css"), "/* outdated */")?;
        let check = run(path, true);
        assert!(check.is_err_and(|e| e.to_string().contains("drifted")));
        assert_eq!(
            fs::read_to_string(path.join("tokens.css"))?,
            "/* outdated */"
        );
        run(path, false)?;
        run(path, true)
    }

    #[test]
    fn rejects_missing_keys_and_alias_cycles() -> Result<()> {
        let mut tokens = source()?;
        tokens["theme"]["dark"]["accent"]["$value"] = "{theme.dark.focus}".into();
        assert!(project(&tokens).is_err());
        let mut tokens = source()?;
        tokens["theme"]["light"]["extra"] = tokens["theme"]["light"]["text"].clone();
        assert!(project(&tokens).is_err());
        let mut tokens = source()?;
        tokens["overlay-hero"]["$value"][0]["position"] = 1.5.into();
        assert!(project(&tokens).is_err());
        Ok(())
    }

    #[test]
    fn square_geometry_and_text_shadow_survive_generation() -> Result<()> {
        let css = project(&source()?)?;
        for rule in [
            "--radius-sm: 0;",
            "--radius-control: 0;",
            "--radius-panel: 0;",
            "--radius-dialog: 0;",
            "--radius-pill: 999px;",
            "--stroke-strong: 2px;",
            "--shadow-pixel-text: 2px 2px 0 rgb(0 0 0 / 0.5);",
            "--overlay-hero: linear-gradient(",
            "--glow-footer: radial-gradient(",
            "--font-ui: var(--font-body);",
        ] {
            assert!(css.contains(rule), "missing {rule}");
        }
        Ok(())
    }

    #[test]
    fn opaque_pairs_meet_unrounded_contrast_thresholds() -> Result<()> {
        let tokens = source()?;
        for mode in ["dark", "light"] {
            let luminance = |key: &str| -> Result<f64> {
                let mut source = if let Some(tier) = key.strip_prefix("rarity-") {
                    &tokens["theme"][mode]["rarity"][tier]["$value"]
                } else {
                    &tokens["theme"][mode][key]["$value"]
                };
                let mut seen = BTreeSet::new();
                while let Some(path) = reference(source) {
                    ensure!(seen.insert(path), "cyclic contrast alias {path}");
                    source = &path.split('.').fold(&tokens, |node, k| &node[k])["$value"];
                }
                ensure!(source.get("alpha").is_none(), "{key} must be opaque");
                let [r, g, b] = channels(source)?.map(|byte| {
                    let c = byte as f64 / 255.0;
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                });
                Ok(0.2126 * r + 0.7152 * g + 0.0722 * b)
            };
            let check = |ink: &str, fill: &str, minimum: f64| -> Result<()> {
                let (a, b) = (luminance(ink)?, luminance(fill)?);
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                ensure!(ratio >= minimum, "{mode} {ink} on {fill} = {ratio}");
                Ok(())
            };
            for fill in [
                "canvas",
                "canvas-band",
                "surface",
                "card",
                "raised",
                "selected",
            ] {
                for ink in [
                    "text",
                    "muted",
                    "accent",
                    "success",
                    "warning",
                    "danger",
                    "info",
                    "rarity-common",
                    "rarity-uncommon",
                    "rarity-rare",
                    "rarity-epic",
                    "rarity-legendary",
                    "rarity-mythic",
                ] {
                    check(ink, fill, 4.5)?;
                }
                for ink in ["edge", "edge-strong", "focus"] {
                    check(ink, fill, 3.0)?;
                }
            }
            for tone in ["neutral", "red", "blue", "yellow", "green", "pink", "amber"] {
                check(&format!("on-tag-{tone}"), &format!("tag-{tone}"), 4.5)?;
            }
            // The game face always carries light lettering, including in light mode.
            let game = luminance("game-accent")?;
            let near_white = ((250.0_f64 / 255.0 + 0.055) / 1.055).powf(2.4);
            assert!((near_white + 0.05) / (game + 0.05) >= 4.5);
            for ink in ["success", "warning", "danger", "info"] {
                check(ink, &format!("{ink}-soft"), 4.5)?;
            }
            for fill in ["action", "action-hover", "action-pressed"] {
                check("on-action", fill, 4.5)?;
            }
            for n in 1..=6 {
                check(&format!("series-{n}"), "surface", 3.0)?;
            }
        }
        Ok(())
    }
}
