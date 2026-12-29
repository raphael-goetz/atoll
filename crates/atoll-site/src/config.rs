//! Parse one private TOML file. Report field names, never the owner's values.

use std::{fs, path::Path};

use toml::{Table, Value};
use url::Url;

pub(crate) struct Publish {
    pub(crate) address: String,
    pub(crate) email: String,
    pub(crate) repository: Option<String>,
    pub(crate) licence: Option<String>,
    pub(crate) join: Option<Join>,
    /// Named in the privacy notice, with or without an imprint.
    pub(crate) operator: String,
    /// The address lines, unless the owner declared that none are needed.
    pub(crate) imprint: Option<Vec<String>>,
    pub(crate) host: Host,
}

impl Publish {
    /// Path from the host root, including the final slash, even on a project site.
    pub(crate) fn site_path(&self) -> Result<String, url::ParseError> {
        let address = Url::parse(&self.address)?;
        Ok(format!("{}/", address.path().trim_end_matches('/')))
    }

    /// An owner-supplied link can point back into this same static site.
    /// Only destinations outside it need a third-party service notice.
    pub(crate) fn local_reference(&self, href: &str) -> Option<String> {
        let base = Url::parse(&self.address).ok()?;
        let url = Url::parse(href).ok()?;
        if url.origin() != base.origin() {
            return None;
        }
        let prefix = base.path().trim_end_matches('/');
        let file = match url.path().strip_prefix(prefix)? {
            "" | "/" => "index.html",
            path => path.strip_prefix('/')?,
        };
        Some(match url.fragment() {
            Some(fragment) => format!("{file}#{fragment}"),
            None => file.to_string(),
        })
    }
}

pub(crate) struct Join {
    pub(crate) label: String,
    pub(crate) link: String,
}

pub(crate) struct Host {
    pub(crate) name: String,
    /// The host's own privacy notice covers retention and transfers.
    pub(crate) privacy: String,
}

pub(crate) fn read(path: &Path, issues: &mut Vec<String>) -> Option<Publish> {
    let Ok(text) = fs::read_to_string(path) else {
        issues.push("The publish file is missing or unreadable.".into());
        return None;
    };
    match toml::from_str::<Table>(&text) {
        Ok(fields) => parse(&fields, issues),
        Err(error) => {
            // Displaying a TOML error verbatim would print the private input.
            let line = error.span().map_or(1, |span| {
                text.bytes()
                    .take(span.start)
                    .filter(|b| *b == b'\n')
                    .count()
                    + 1
            });
            issues.push(format!(
                "The publish file needs valid TOML near line {line}."
            ));
            None
        }
    }
}

pub(crate) fn local_path(text: &str) -> bool {
    if text.contains(env!("CARGO_MANIFEST_DIR")) {
        return true;
    }
    let lower = text.to_ascii_lowercase().replace('\\', "/");
    lower.contains("file:/")
        || lower.contains(":/users/")
        || lower
            .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '>' | '(' | '='))
            .any(|word| {
                [
                    "/users/",
                    "/home/",
                    "/private/",
                    "/tmp/",
                    "/var/folders/",
                    "/volumes/",
                    "/target/final/",
                ]
                .iter()
                .any(|prefix| word.starts_with(prefix))
            })
}

pub(crate) fn has_todo(value: &str) -> bool {
    value
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("TODO"))
}

fn example(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let url = Url::parse(&lower).ok();
    let domain = url
        .as_ref()
        .and_then(Url::host_str)
        .or_else(|| lower.rsplit_once('@').map(|(_, domain)| domain))
        .unwrap_or_default()
        .trim_end_matches('.');
    lower.starts_with("example ")
        || lower == "example"
        || [
            "example.com",
            "example.net",
            "example.org",
            "invalid",
            "example",
        ]
        .iter()
        .any(|reserved| domain == *reserved || domain.ends_with(&format!(".{reserved}")))
}

fn check_text(name: &str, value: &str, issues: &mut Vec<String>) {
    if value.trim().is_empty() {
        issues.push(format!("{name} cannot be blank."));
    } else if example(value) {
        issues.push(format!("{name} still has an example value."));
    } else if value.chars().any(char::is_control) {
        issues.push(format!("{name} must fit on one line."));
    }
    if local_path(value) {
        issues.push(format!("{name} contains a local path."));
    }
    if has_todo(value) {
        issues.push(format!("{name} still contains TODO."));
    }
    if value.to_ascii_lowercase().contains("noindex") {
        issues.push(format!("{name} still contains noindex."));
    }
}

fn field(fields: &Table, name: &str, issues: &mut Vec<String>) -> String {
    let key = name.rsplit('.').next().unwrap_or(name);
    let Some(value) = fields.get(key).and_then(Value::as_str) else {
        issues.push(format!("{name} must be supplied as text."));
        return String::new();
    };
    let value = value.trim();
    check_text(name, value, issues);
    value.to_string()
}

fn keys(table: &Table, prefix: &str, allowed: &[&str], issues: &mut Vec<String>) {
    for name in table.keys().filter(|key| !allowed.contains(&key.as_str())) {
        if name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            issues.push(format!("{prefix}{name} is not a publish field."));
        } else {
            issues.push("The publish file contains an unknown field.".into());
        }
    }
}

pub(crate) fn https(value: &str) -> bool {
    value.starts_with("https://")
        && !value.starts_with("https:///")
        && !value.contains(['\\', '"', '<', '>'])
        && !value.contains(char::is_whitespace)
        && Url::parse(value).is_ok_and(|url| {
            url.has_host()
                && !url.path().starts_with("//")
                && url.username().is_empty()
                && url.password().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| host != "localhost" && !host.ends_with(".localhost"))
        })
}

fn link(fields: &Table, name: &str, issues: &mut Vec<String>) -> String {
    let value = field(fields, name, issues);
    if !value.is_empty() && !https(&value) {
        issues.push(format!("{name} must be an https link without credentials."));
    }
    value
}

fn mailbox(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn parse(fields: &Table, issues: &mut Vec<String>) -> Option<Publish> {
    let before = issues.len();
    keys(
        fields,
        "",
        &[
            "address",
            "email",
            "repository",
            "licence",
            "join",
            "operator",
            "imprint",
            "host",
        ],
        issues,
    );
    let address = link(fields, "address", issues);
    if address.ends_with('/') || address.contains(['#', '?']) {
        issues.push("address must have no trailing slash, query or fragment.".into());
    }
    if let Ok(url) = Url::parse(&address) {
        let domain = url.domain().unwrap_or_default().trim_end_matches('.');
        if !domain.contains('.') {
            issues.push("address needs a complete domain name with a dot.".into());
        }
        let path = url.path().to_ascii_lowercase();
        if path.ends_with(".html") || path.ends_with(".htm") {
            issues.push("address must name the site, not a page such as index.html.".into());
        }
    }
    let email = field(fields, "email", issues);
    if !email.is_empty() && !mailbox(&email) {
        issues.push("email must be a contact email address.".into());
    }
    let repository = fields
        .contains_key("repository")
        .then(|| link(fields, "repository", issues));
    let licence = fields
        .contains_key("licence")
        .then(|| field(fields, "licence", issues));
    if repository.is_some() != licence.is_some() {
        issues.push("repository and licence belong together. Set both or neither.".into());
    }
    let empty = Table::new();
    let join = fields.get("join").map(|value| {
        let join = value.as_table().unwrap_or(&empty);
        keys(join, "join.", &["label", "link"], issues);
        Join {
            label: field(join, "join.label", issues),
            link: link(join, "join.link", issues),
        }
    });
    let host = fields
        .get("host")
        .and_then(Value::as_table)
        .unwrap_or(&empty);
    keys(host, "host.", &["name", "privacy"], issues);
    let host = Host {
        name: field(host, "host.name", issues),
        privacy: link(host, "host.privacy", issues),
    };
    let operator = fields
        .get("operator")
        .and_then(Value::as_table)
        .unwrap_or(&empty);
    keys(operator, "operator.", &["name"], issues);
    let operator = field(operator, "operator.name", issues);
    let imprint = match fields.get("imprint") {
        Some(Value::Boolean(false)) => None,
        Some(Value::Table(imprint)) => {
            keys(imprint, "imprint.", &["address"], issues);
            let mut address = Vec::new();
            if let Some(lines) = imprint
                .get("address")
                .and_then(Value::as_array)
                .filter(|lines| !lines.is_empty())
            {
                for (i, line) in lines.iter().enumerate() {
                    let line = line.as_str().unwrap_or_default().trim();
                    check_text(&format!("imprint.address[{}]", i + 1), line, issues);
                    address.push(line.to_string());
                }
            } else {
                issues.push("imprint.address needs at least one address line in a list.".into());
            }
            Some(address)
        }
        _ => {
            issues.push("imprint needs an address, or an explicit false.".into());
            None
        }
    };
    (before == issues.len()).then_some(Publish {
        address,
        email,
        repository,
        licence,
        join,
        operator,
        imprint,
        host,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(input: &str) -> String {
        let mut issues = Vec::new();
        assert!(parse(&toml::from_str(input).unwrap(), &mut issues).is_none());
        issues.join("\n")
    }

    #[test]
    fn all_required_keys_are_named_at_once() {
        let missing = errors("");
        for field in [
            "address",
            "email",
            "operator.name",
            "host.name",
            "host.privacy",
            "imprint",
        ] {
            assert!(missing.contains(field), "{field}");
        }
    }

    #[test]
    fn placeholders_are_words_or_reserved_domains() {
        assert!(!has_todo("Mastodon"));
        assert!(!example("https://nonexample.org/users/page"));
        assert!(!local_path("https://isles.test/users/page"));
        assert!(example("https://a.example.org/visit"));
        assert!(!https("https://isles.test//elsewhere"));
    }

    #[test]
    fn every_sample_field_is_rejected_even_when_optional() {
        let report = errors(include_str!("../publish.example.toml"));
        for field in [
            "address",
            "email",
            "repository",
            "licence",
            "join.label",
            "join.link",
            "host.name",
            "host.privacy",
            "operator.name",
            "imprint.address",
        ] {
            assert!(
                report.contains(&format!("{field} ")) || report.contains(&format!("{field}[")),
                "{field}"
            );
        }
    }

    #[test]
    fn the_address_names_a_public_site_and_not_a_page() {
        let domain = "address needs a complete domain";
        let page = "address must name the site";
        for (address, problem) in [
            ("https://atoll", domain),
            ("https://atoll.", domain),
            ("https://192.0.2.1", domain),
            ("https://isles.test/index.html", page),
            ("https://isles.test/atoll/INDEX.HTML", page),
        ] {
            let report = errors(&format!("address = '{address}'"));
            assert!(report.contains(problem), "{address}: {report}");
        }
        let fine = errors("address = 'https://isles.test/atoll'");
        assert!(!fine.contains("address needs") && !fine.contains("address must"));
    }

    #[test]
    fn a_code_link_needs_a_licence_line_and_the_other_way_round() {
        for line in [
            "repository = 'https://source.isles.test/code'",
            "licence = 'Test distribution'",
        ] {
            assert!(errors(line).contains("Set both or neither"), "{line}");
        }
        assert!(!errors("").contains("Set both or neither"));
        assert!(!errors(include_str!("../publish.example.toml")).contains("both or neither"));
    }

    #[test]
    fn field_errors_do_not_echo_the_owners_values() {
        let report = errors(
            r#"
address = "http://isles.test/"
email = "unusable"
repository = "file:///private"
imprint = true
[join]
link = "http://join.test"
[host]
name = "TODO"
privacy = "http://host.test/privacy"
"#,
        );
        for key in [
            "address must be an https",
            "trailing slash",
            "email",
            "repository",
            "imprint",
            "join.link",
            "join.label",
            "host.name",
            "host.privacy must be an https",
            "operator.name",
        ] {
            assert!(report.contains(key), "{key}");
        }
        assert!(!report.contains("unusable"));
    }
}
