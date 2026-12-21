//! Test-only audit: every scroll container is a containing block.
//!
//! A scroll container clips only the absolutely positioned descendants whose
//! containing block is the container or lies inside it. Without a positioned
//! ancestor, visually hidden text resolves against the initial containing
//! block and stretches the document past the app shell. Every selector that
//! sets `overflow` to `auto` or `scroll` must therefore also set a non-static
//! `position`, or `contain` with layout or paint. Xtask runs the same audit
//! on the packaged Studio stylesheet.

/// Subjects positioned by the user agent: `Panel` renders the dialog classes
/// only on `dialog` (absolute, fixed while modal), and fullscreen elements
/// are forced to `position: fixed`.
const UA_POSITIONED: [&str; 6] = [
    "dialog",
    ":modal",
    ":fullscreen",
    ".ui-modal",
    ".ui-drawer",
    ".ui-palette",
];

/// Gallery specimens that lay a floating layer out in flow. Positioning them
/// would apply the inline placement or the popup insets. Studio never renders
/// these wrappers.
const STATIC_SPECIMENS: [&str; 2] = [
    ".gallery .ui-floating",
    ".ui-control-samples .ui-combo-popup",
];

struct Rule {
    conditions: Vec<String>,
    selectors: Vec<String>,
    declarations: Vec<(String, String)>,
}

/// Describes each scroll container that is not a containing block.
pub(crate) fn violations(css: &str) -> Vec<String> {
    let mut sheet = Vec::new();
    collect(&strip_comments(css), &[], &mut sheet);
    let mut scrollers = Vec::new();
    let mut found = Vec::new();
    for rule in sheet
        .iter()
        .filter(|rule| rule.declarations.iter().any(scrolls))
    {
        let contained = rule.declarations.iter().any(contains);
        for selector in &rule.selectors {
            let subject = subject(selector);
            let exempt = |simples: &Vec<String>| {
                positioned_by_agent(simples)
                    || holds_no_boxes(simples)
                    || covered(simples, rule, &sheet)
            };
            if !contained && !subject.iter().all(exempt) {
                found.push(format!(
                    "{} scrolls without a containing block",
                    context(rule, selector)
                ));
            }
            scrollers.extend(subject);
        }
    }
    for rule in sheet.iter().filter(|rule| {
        rule.declarations
            .iter()
            .any(|(property, value)| property == "position" && value == "static")
    }) {
        for selector in &rule.selectors {
            let resets = subject(selector).iter().any(|simples| {
                positioned_by_agent(simples)
                    || scrollers
                        .iter()
                        .any(|scroller| scroller.iter().all(|simple| simples.contains(simple)))
            });
            if resets && !STATIC_SPECIMENS.contains(&selector.as_str()) {
                found.push(format!(
                    "{} resets a scroll container to position: static",
                    context(rule, selector)
                ));
            }
        }
    }
    found
}

fn context(rule: &Rule, selector: &str) -> String {
    rule.conditions
        .iter()
        .map(|condition| format!("{condition} "))
        .chain([selector.to_owned()])
        .collect()
}

fn scrolls((property, value): &(String, String)) -> bool {
    [
        "overflow",
        "overflow-x",
        "overflow-y",
        "overflow-block",
        "overflow-inline",
    ]
    .contains(&property.as_str())
        && value
            .split_whitespace()
            .any(|keyword| keyword == "auto" || keyword == "scroll")
}

fn contains((property, value): &(String, String)) -> bool {
    match property.as_str() {
        "position" => value != "static",
        "contain" => value
            .split_whitespace()
            .any(|keyword| ["layout", "paint", "strict", "content"].contains(&keyword)),
        _ => false,
    }
}

fn positioned_by_agent(simples: &[String]) -> bool {
    simples
        .iter()
        .any(|simple| UA_POSITIONED.contains(&simple.as_str()))
}

// Generated boxes and form controls have no element descendants.
fn holds_no_boxes(simples: &[String]) -> bool {
    simples
        .iter()
        .any(|simple| ["::before", "::after", "textarea", "input"].contains(&simple.as_str()))
}

// An unconditional (or equally conditional) single-compound rule that matches
// every element of this subject, such as `.ui-bar` for `.ui-shell > .ui-bar:not(…)`.
fn covered(simples: &[String], scroller: &Rule, sheet: &[Rule]) -> bool {
    sheet.iter().any(|rule| {
        (rule.conditions.is_empty() || rule.conditions == scroller.conditions)
            && rule.declarations.iter().any(contains)
            && rule.selectors.iter().any(|selector| {
                compounds(selector).len() == 1
                    && subject(selector)
                        .iter()
                        .any(|general| general.iter().all(|simple| simples.contains(simple)))
            })
    })
}

fn strip_comments(css: &str) -> String {
    let mut text = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        text.push_str(&rest[..start]);
        rest = rest[start + 2..]
            .split_once("*/")
            .map_or("", |(_, tail)| tail);
    }
    text.push_str(rest);
    text
}

// Style rules, descending into conditional group rules. Font faces and
// keyframes hold no selectors.
fn collect(css: &str, conditions: &[String], sheet: &mut Vec<Rule>) {
    for (prelude, body) in blocks(css) {
        let prelude = prelude.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(name) = prelude.strip_prefix('@') {
            if ["media", "container", "supports", "layer", "scope"]
                .iter()
                .any(|group| name.starts_with(group))
            {
                let mut nested = conditions.to_vec();
                nested.push(prelude.clone());
                collect(body, &nested, sheet);
            }
            continue;
        }
        let declarations = split_top(body, ';')
            .iter()
            .filter_map(|declaration| declaration.split_once(':'))
            .map(|(property, value)| {
                let value = value.trim().trim_end_matches("!important").trim();
                (
                    property.trim().to_ascii_lowercase(),
                    value.to_ascii_lowercase(),
                )
            })
            .collect();
        sheet.push(Rule {
            conditions: conditions.to_vec(),
            selectors: split_top(&prelude, ','),
            declarations,
        });
    }
}

// Top-level `prelude { body }` pairs, skipping statements such as `@import`.
fn blocks(css: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let (mut depth, mut quote, mut start, mut open) = (0, None, 0, 0);
    for (index, character) in css.char_indices() {
        match (quote, character) {
            (Some(closing), _) if character == closing => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(character),
            (None, '{') => {
                if depth == 0 {
                    open = index;
                }
                depth += 1;
            }
            (None, '}') if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    found.push((css[start..open].trim(), &css[open + 1..index]));
                    start = index + 1;
                }
            }
            (None, ';') if depth == 0 => start = index + 1,
            _ => {}
        }
    }
    found
}

// Splits on a separator outside parentheses, brackets and quotes.
fn split_top(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let (mut depth, mut quote, mut part) = (0, None, String::new());
    for character in text.chars() {
        match (quote, character) {
            (Some(closing), _) if character == closing => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(character),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, _) if character == separator && depth == 0 => {
                parts.push(std::mem::take(&mut part));
                continue;
            }
            _ => {}
        }
        part.push(character);
    }
    parts.push(part);
    parts
        .into_iter()
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

// Compound selectors, split at descendant, child and sibling combinators.
fn compounds(selector: &str) -> Vec<String> {
    let mut found = Vec::new();
    let (mut depth, mut compound) = (0, String::new());
    for character in selector.chars() {
        match character {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 && (character.is_whitespace() || matches!(character, '>' | '+' | '~')) {
            if !compound.is_empty() {
                found.push(std::mem::take(&mut compound));
            }
        } else {
            compound.push(character);
        }
    }
    if !compound.is_empty() {
        found.push(compound);
    }
    found
}

// The simple selectors of the subject compound, one list per alternative of
// each top-level `:is()` or `:where()` of simple compounds.
fn subject(selector: &str) -> Vec<Vec<String>> {
    match compounds(selector).last() {
        Some(compound) => alternatives(compound),
        None => Vec::new(),
    }
}

fn alternatives(compound: &str) -> Vec<Vec<String>> {
    let mut lists = vec![Vec::new()];
    for simple in simples(compound) {
        let options = simple
            .strip_prefix(":is(")
            .or_else(|| simple.strip_prefix(":where("))
            .and_then(|inner| inner.strip_suffix(')'))
            .map(|inner| split_top(inner, ','))
            .filter(|options| options.iter().all(|option| compounds(option).len() == 1));
        lists = match options {
            Some(options) => lists
                .iter()
                .flat_map(|list| {
                    options
                        .iter()
                        .flat_map(|option| alternatives(option))
                        .map(move |option| [list.clone(), option].concat())
                })
                .collect(),
            None => lists
                .into_iter()
                .map(|mut list| {
                    list.push(simple.clone());
                    list
                })
                .collect(),
        };
    }
    lists
}

fn simples(compound: &str) -> Vec<String> {
    let mut found = Vec::new();
    let (mut depth, mut simple, mut previous) = (0, String::new(), ' ');
    for character in compound.chars() {
        let starts = depth == 0
            && matches!(character, '.' | '#' | '[' | ':')
            && !(character == ':' && previous == ':');
        if starts && !simple.is_empty() {
            found.push(std::mem::take(&mut simple));
        }
        match character {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        simple.push(character);
        previous = character;
    }
    if !simple.is_empty() {
        found.push(simple);
    }
    found
}

#[test]
fn flags_scroll_containers_without_a_containing_block() {
    let css = r#"
/* .ignored { overflow: auto } */
@font-face { font-family: "A{b"; src: url("fonts/a.woff2") }
.open { overflow: hidden auto; color: red }
.held { overflow: auto; position: relative }
.painted { overflow-y: scroll; contain: inline-size paint }
.clipped { overflow: clip }
.bar { position: sticky }
@media (width < 1px) { .shell > .bar:not(:has(a[href])) { overflow: auto } }
@container rail (width < 1px) { .deep .list { overflow-x: auto } }
.ui :where(.ui-modal,.ui-drawer) { overflow: auto }
.ui dialog.ui-drawer[data-docked=true] { position: static }
.pane:fullscreen,.field textarea,.mirror::after { overflow: auto }
.held.quiet { position: static }
"#;
    assert_eq!(
        violations(css),
        [
            ".open scrolls without a containing block",
            "@container rail (width < 1px) .deep .list scrolls without a containing block",
            ".ui dialog.ui-drawer[data-docked=true] resets a scroll container to position: static",
            ".held.quiet resets a scroll container to position: static",
        ]
    );
}
