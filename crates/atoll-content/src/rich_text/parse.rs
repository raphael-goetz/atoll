use super::{
    Action, DECORATIONS, Diagnostic, Kind, MAX_SOURCE_BYTES, Node, Part, Style, Template, error,
    forbidden, rgb,
};

/// Whether a declaration has a usable, unreserved name.
pub fn valid_placeholder(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.'))
        && !DECORATIONS.iter().any(|d| d.1 == name)
        && !matches!(
            name,
            "color" | "gradient" | "font" | "hover" | "click" | "translate" | "keybind"
        )
}

impl Template {
    /// Parse author markup. Check bindings with [Self::validate] before publication.
    pub fn parse(source: &str) -> Result<Self, Diagnostic> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(error(
                source.floor_char_boundary(MAX_SOURCE_BYTES),
                "markup exceeds 8192 UTF-8 bytes",
            ));
        }
        if let Some(offset) = source.find(forbidden) {
            return Err(error(
                offset,
                "remove control characters and legacy formatting codes",
            ));
        }
        let mut parser = Parser {
            input: source.char_indices().peekable(),
            nodes: 0,
        };
        parser.group(None, 0, false).map(Self)
    }
}

struct Parser<'a> {
    input: std::iter::Peekable<std::str::CharIndices<'a>>,
    nodes: usize,
}

impl Parser<'_> {
    // Read text or tag contents, leaving the delimiter to the caller.
    fn read(&mut self, delimiter: char) -> Result<String, Diagnostic> {
        let mut s = String::new();
        while let Some(&(offset, c)) = self.input.peek() {
            if c == delimiter {
                break;
            }
            self.input.next();
            match c {
                '\\' => match self.input.next() {
                    Some((_, escaped @ ('<' | '>' | '\\'))) => s.push(escaped),
                    _ => return Err(error(offset, "escape only <, > or backslash")),
                },
                '<' | '>' => return Err(error(offset, "escape literal angle brackets")),
                _ => s.push(c),
            }
        }
        Ok(s)
    }

    fn group(
        &mut self,
        opening: Option<(usize, &str)>,
        depth: usize,
        gradient: bool,
    ) -> Result<Vec<Node>, Diagnostic> {
        let mut out = Vec::new();
        while let Some(&(offset, c)) = self.input.peek() {
            let part = if c == '<' {
                self.input.next();
                let tag = self.read('>')?;
                if self.input.next().is_none() {
                    return Err(error(offset, "unterminated tag"));
                }
                if let Some(end) = tag.strip_prefix('/') {
                    if opening.map(|(_, name)| name) != Some(end) {
                        return Err(error(offset, "closing tag does not match open tag"));
                    }
                    return Ok(out);
                }
                let (name, arg) = tag
                    .split_once(':')
                    .map_or((tag.as_str(), None), |(n, a)| (n, Some(a)));
                let mut part = parse_tag(name, arg, offset)?;
                if gradient
                    && matches!(
                        part,
                        Part::Translate(_)
                            | Part::Keybind(_)
                            | Part::Span(Style::Gradient(..) | Style::Color(_), _)
                    )
                {
                    return Err(error(
                        offset,
                        "gradients require literal or substituted text without nested colors",
                    ));
                }
                if let Part::Span(style, children) = &mut part {
                    if depth == 16 {
                        return Err(error(offset, "markup exceeds 16 nested tags"));
                    }
                    *children = self.group(
                        Some((offset, name)),
                        depth + 1,
                        gradient || matches!(style, Style::Gradient(..)),
                    )?;
                }
                part
            } else {
                Part::Text(self.read('<')?)
            };
            self.nodes += 1;
            if self.nodes > 512 {
                return Err(error(offset, "markup exceeds 512 nodes"));
            }
            out.push(Node { offset, part });
        }
        if let Some((offset, _)) = opening {
            return Err(error(offset, "missing closing tag"));
        }
        Ok(out)
    }
}

fn client_key(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
}

fn parse_tag(name: &str, arg: Option<&str>, offset: usize) -> Result<Part, Diagnostic> {
    let bad = |message| error(offset, message);
    let style = match (name, arg) {
        ("color", Some(s)) if rgb(s).is_some() => Style::Color(s.to_ascii_lowercase()),
        ("color", _) => return Err(bad("supply a named color or #rrggbb")),
        ("gradient", Some(s)) => {
            let (start, end) = s
                .split_once(':')
                .and_then(|(a, b)| Some((rgb(a)?, rgb(b)?)))
                .ok_or_else(|| bad("supply two gradient colors separated by a colon"))?;
            Style::Gradient(start, end)
        }
        ("font", Some(s)) if s.len() <= 128 => Style::Font(
            s.parse()
                .map_err(|_| bad("use a namespaced font identifier"))?,
        ),
        ("hover", Some(s)) if !s.trim().is_empty() && s.chars().count() <= 256 => {
            Style::Hover(s.into())
        }
        ("hover", _) => return Err(bad("supply 1 to 256 characters of plain hover text")),
        ("click", Some("support")) => Style::Click(Action::Support),
        ("click", Some("help")) => Style::Click(Action::Help),
        ("click", _) => return Err(bad("use the registered support or help action")),
        ("translate", Some(s)) if client_key(s) => return Ok(Part::Translate(s.into())),
        ("keybind", Some(s)) if s.starts_with("key.") && client_key(s) => {
            return Ok(Part::Keybind(s.into()));
        }
        _ if valid_placeholder(name) => {
            let kind = match arg {
                None | Some("text") => Kind::Text,
                Some("int") => Kind::Int,
                Some("bool") => Kind::Bool,
                _ => return Err(bad("expected placeholder type text, int or bool")),
            };
            return Ok(Part::Placeholder(name.into(), kind));
        }
        (_, None) if let Some((decoration, _, _)) = DECORATIONS.iter().find(|d| d.1 == name) => {
            Style::Decoration(*decoration)
        }
        _ => return Err(bad("unknown tag or invalid argument")),
    };
    Ok(Part::Span(style, Vec::new()))
}
