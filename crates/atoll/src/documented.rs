//! Every `atoll` command line in the documentation must parse with the real
//! command definition and name operations that exist.

use std::{
    fs,
    path::{Path, PathBuf},
};

use atoll_ops::{Context, Registry};
use clap::{Command, error::ErrorKind};

use crate::{command, remote};

/// Values a guide has the reader add to the code before the command that uses them.
const ADDED: [(&str, &str); 1] = [("docs/guide/add-a-template.md", "sprint")];

fn markdown(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![root.join("README.md")];
    let mut open: Vec<_> = ["guide", "architecture", "api", "development"]
        .iter()
        .map(|dir| root.join("docs").join(dir))
        .collect();
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                found.push(path);
            }
        }
    }
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let readme = entry.unwrap().path().join("README.md");
        if readme.is_file() {
            found.push(readme);
        }
    }
    found.sort();
    found
}

/// Shell blocks, and the prose around all blocks.
fn sections(text: &str) -> (Vec<String>, String) {
    let (mut blocks, mut prose) = (Vec::new(), String::new());
    let mut fence: Option<bool> = None;
    for line in text.lines() {
        if let Some(language) = line.trim_start().strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => {
                    let shell = matches!(language.trim(), "sh" | "bash" | "shell" | "console");
                    if shell {
                        blocks.push(String::new());
                    }
                    Some(shell)
                }
            };
            continue;
        }
        let target = match fence {
            Some(true) => blocks.last_mut().unwrap(),
            Some(false) => continue,
            None => &mut prose,
        };
        target.push_str(line);
        target.push('\n');
    }
    (blocks, prose)
}

/// Split shell text into commands. Covers what the documentation uses:
/// quotes, line continuations, comments, redirections and separators.
fn commands(text: &str) -> Vec<Vec<String>> {
    let (mut all, mut words) = (Vec::new(), Vec::new());
    let mut word: Option<String> = None;
    let mut skip_target = false;
    let mut chars = text.chars().peekable();
    let finish = |word: &mut Option<String>, words: &mut Vec<String>, skip: &mut bool| {
        if let Some(done) = word.take()
            && !std::mem::take(skip)
        {
            words.push(done);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                let word = word.get_or_insert_default();
                while let Some(inner) = chars.next().filter(|inner| *inner != c) {
                    match inner {
                        '\\' if c == '"' => word.extend(chars.next()),
                        _ => word.push(inner),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(escaped) => word.get_or_insert_default().push(escaped),
            },
            '#' if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            '<' | '>' if word.is_none() && chars.peek().is_some_and(|c| !c.is_alphabetic()) => {
                skip_target = true;
            }
            '\n' | ';' | '|' | '&' => {
                finish(&mut word, &mut words, &mut skip_target);
                if !words.is_empty() {
                    all.push(std::mem::take(&mut words));
                }
            }
            c if c.is_whitespace() => finish(&mut word, &mut words, &mut skip_target),
            c => word.get_or_insert_default().push(c),
        }
    }
    finish(&mut word, &mut words, &mut skip_target);
    if !words.is_empty() {
        all.push(words);
    }
    all
}

/// The arguments of an `atoll` call, also behind `sudo`, `cargo run` or a
/// client that starts it.
fn call(words: &[String]) -> Option<Vec<String>> {
    let atoll = |word: &String| word == "atoll" || word == "./atoll";
    let start = words
        .iter()
        .position(|word| !word.contains('=') || word.starts_with('-'))?;
    let rest = &words[start..];
    let args = if atoll(&rest[0]) {
        &rest[1..]
    } else if rest[0] == "sudo" && rest.get(1).is_some_and(|w| w == "-u") {
        rest.get(3).filter(|w| atoll(w))?;
        &rest[4..]
    } else {
        let end = rest.iter().position(|word| word == "--")?;
        let run = rest.starts_with(&["cargo".into(), "run".into()])
            && rest[..end].windows(2).any(|pair| pair == ["-p", "atoll"]);
        if run {
            &rest[end + 1..]
        } else {
            rest.get(end + 1).filter(|w| atoll(w))?;
            &rest[end + 2..]
        }
    };
    Some(args.to_vec())
}

fn check(registry: &Registry, args: &[String], mention: bool) -> Result<(), String> {
    let mut cli = command(registry, &Context::local());
    let line = std::iter::once("atoll".to_owned()).chain(args.iter().cloned());
    let matches = match cli.try_get_matches_from_mut(line) {
        Ok(matches) => matches,
        Err(error) => {
            let open = args.iter().any(|arg| arg.contains(['$', '<']));
            return match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => Ok(()),
                ErrorKind::ValueValidation if mention || open => Ok(()),
                // Prose names a command without repeating all its options.
                ErrorKind::MissingRequiredArgument
                | ErrorKind::MissingSubcommand
                | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                    if mention =>
                {
                    Ok(())
                }
                _ => Err(error.to_string()),
            };
        }
    };
    remote::check_leading(&cli, &matches).map_err(|error| error.to_string())?;
    let operation = matches
        .subcommand_matches("ops")
        .and_then(|ops| ops.subcommand())
        .filter(|(name, _)| matches!(*name, "call" | "describe"))
        .and_then(|(_, args)| args.get_one::<String>("name"));
    match operation {
        Some(name) if !name.starts_with(['$', '<']) && registry.descriptor(name).is_none() => {
            Err(format!("there is no operation {name}"))
        }
        _ => Ok(()),
    }
}

#[test]
fn documented_command_lines_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let registry = atoll_auth::registry().unwrap();
    let (mut checked, mut wrong) = (0, Vec::new());
    for path in markdown(&root) {
        let text = fs::read_to_string(&path).unwrap();
        let (blocks, prose) = sections(&text);
        let blocks = blocks.iter().map(|block| (block.as_str(), false));
        let spans = prose
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|span| span.starts_with("atoll ") || span.starts_with("./atoll "))
            .map(|span| (span, true));
        for (text, mention) in blocks.chain(spans) {
            let text = if mention {
                text.replace('\n', " ")
            } else {
                text.to_owned()
            };
            for words in commands(&text) {
                let Some(args) = call(&words) else { continue };
                checked += 1;
                if let Err(error) = check(&registry, &args, mention) {
                    let file = path.strip_prefix(&root).unwrap().display();
                    let added = |(guide, value): (&str, &str)| {
                        path.ends_with(guide)
                            && error.starts_with(&format!("error: invalid value '{value}'"))
                    };
                    if !ADDED.into_iter().any(added) {
                        wrong.push(format!("{file}: atoll {}\n{error}", args.join(" ")));
                    }
                }
            }
        }
    }
    assert!(checked > 60, "only {checked} command lines were found");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_check_reads_the_shell_forms_the_documentation_uses() {
    let text = "A=1 atoll ops call \\\n  plan.get --input '{\"a\": 1,\n\"b\":2}' < file && ./atoll up # note\nsudo -u atoll atoll status\ncargo run -p atoll -- system info\ntar -xzf atoll\nclient add x -- atoll mcp";
    let calls: Vec<_> = commands(text).iter().filter_map(|w| call(w)).collect();
    let expected: [&[&str]; 5] = [
        &["ops", "call", "plan.get", "--input", "{\"a\": 1,\n\"b\":2}"],
        &["up"],
        &["status"],
        &["system", "info"],
        &["mcp"],
    ];
    assert_eq!(calls, expected);
    let registry = atoll_auth::registry().unwrap();
    let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    for line in [
        "system version --labeled",
        "ops call system.version",
        "up --server http://127.0.0.1:1",
        "--server http://127.0.0.1:1 up",
    ] {
        assert!(check(&registry, &words(line), true).is_err(), "{line}");
    }
}

/// An option in a help text must work there. Only these commands talk to a
/// remote host, and each leaf documents what it takes.
#[test]
fn remote_options_are_listed_exactly_where_they_work() {
    fn visit(command: &Command, path: &str, seen: &mut Vec<String>) {
        let listed: Vec<_> = remote::OPTIONS
            .into_iter()
            .filter(|id| {
                command
                    .get_arguments()
                    .any(|arg| arg.get_id() == id && !arg.is_hide_set())
            })
            .collect();
        if !listed.is_empty() && command.get_subcommands().next().is_none() {
            seen.push(format!("{path}: {}", listed.join(" ")));
        }
        for child in command.get_subcommands().filter(|c| c.get_name() != "help") {
            visit(child, &format!("{path} {}", child.get_name()), seen);
        }
    }
    let mut cli = command(&atoll_auth::registry().unwrap(), &Context::local());
    cli.build();
    let mut seen = Vec::new();
    visit(&cli, "atoll", &mut seen);
    seen.sort();
    assert_eq!(
        seen,
        [
            "atoll agent token create: server scope",
            "atoll auth login: server",
            "atoll auth logout: server",
            "atoll auth status: server",
            "atoll game push: server token scope",
            "atoll ops call: server token scope",
            "atoll ops describe: server token scope",
            "atoll ops import-world: server token scope",
            "atoll ops list: server token scope",
            "atoll ops upload: server token scope",
            "atoll part disable: server token scope",
            "atoll part enable: server token scope",
            "atoll part inspect: server token scope",
            "atoll part install: server token scope",
            "atoll part list: server token scope",
            "atoll part remove: server token scope",
            "atoll part replace: server token scope",
            "atoll part update: server token scope",
            "atoll system info: server token scope",
        ]
    );
    let help = cli.render_long_help().to_string();
    assert!(!help.contains("--server"), "{help}");
}
