//! A command that the proxy answers itself. It joins the command tree of the
//! server, because a client asks for completions only of commands it knows.

use pumpkin_data::packet::{CURRENT_MC_VERSION, clientbound, serverbound};
use pumpkin_protocol::{
    VarInt,
    java::{
        client::play::{
            ArgumentType, CCommandSuggestions, CommandSuggestion, ProtoNode, ProtoNodeType,
            StringProtoArgBehavior, SuggestionProviders,
        },
        server::play::SCommandSuggestion,
    },
};
use pumpkin_util::text::TextComponent;

use crate::{WireError, decode, encode, read_varint, write_varint};

/// Add `/name`, or `/name <argument>`, to a command tree. The argument is
/// optional, takes the rest of the line and gets its completions from the
/// server's side. Any other packet, and a tree in an unknown form, gives
/// `None`.
pub fn with_command(
    packet: &[u8],
    name: &str,
    argument: Option<&str>,
) -> Result<Option<Vec<u8>>, WireError> {
    let mut rest = packet;
    if read_varint(&mut rest)? != clientbound::play::COMMANDS {
        return Ok(None);
    }
    let count = read_varint(&mut rest)?;
    // The pinned engine writes the root first and names it at the very end.
    let [0, body @ .., 0] = rest else {
        return Ok(None);
    };
    let mut rest = body;
    let children = read_varint(&mut rest)?;
    let start = rest;
    for _ in 0..children {
        read_varint(&mut rest)?;
    }
    let (Some(next), Some(argument_at), Some(total)) = (
        children.checked_add(1),
        count.checked_add(1),
        count.checked_add(if argument.is_some() { 2 } else { 1 }),
    ) else {
        return Ok(None);
    };
    let mut tree = Vec::with_capacity(packet.len() + 64);
    write_varint(&mut tree, clientbound::play::COMMANDS.0)?;
    write_varint(&mut tree, total)?;
    tree.push(0);
    write_varint(&mut tree, next)?;
    tree.extend_from_slice(&start[..start.len() - rest.len()]);
    write_varint(&mut tree, count)?;
    tree.extend_from_slice(rest);
    let command = ProtoNode {
        children: argument.map(|_| VarInt(argument_at)).into_iter().collect(),
        node_type: ProtoNodeType::Literal {
            name,
            is_executable: true,
            redirect_target: None,
            restricted: false,
        },
    };
    let argument = argument.map(|name| ProtoNode {
        children: Box::new([]),
        node_type: ProtoNodeType::Argument {
            name,
            is_executable: true,
            redirect_target: None,
            parser: ArgumentType::String(StringProtoArgBehavior::GreedyPhrase),
            override_suggestion_type: Some(SuggestionProviders::AskServer),
            restricted: false,
        },
    });
    for node in [Some(command), argument].into_iter().flatten() {
        node.write_to(&mut tree, &CURRENT_MC_VERSION)
            .map_err(WireError::codec)?;
    }
    tree.push(0);
    Ok(Some(tree))
}

/// A client's request to complete the line in its chat field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Completion<'a> {
    /// Number that the answer repeats.
    pub id: i32,
    /// The line up to the cursor, with its slash.
    pub line: &'a str,
}

/// Read a completion request. Another packet gives `None`.
pub fn completion(packet: &[u8]) -> Result<Option<Completion<'_>>, WireError> {
    let mut rest = packet;
    if read_varint(&mut rest)? != serverbound::play::COMMAND_SUGGESTION {
        return Ok(None);
    }
    let request: SCommandSuggestion<'_> = decode(packet)?;
    Ok(Some(Completion {
        id: request.id.0,
        line: request.command,
    }))
}

impl Completion<'_> {
    /// Offer replacements for the line from byte `start` to its end, each
    /// with a plain explanation. The client counts in UTF-16 units.
    pub fn answer(&self, start: usize, offers: &[(&str, &str)]) -> Result<Vec<u8>, WireError> {
        let units = |text: &str| VarInt(i32::try_from(text.encode_utf16().count()).unwrap_or(0));
        let (before, replaced) = self
            .line
            .split_at_checked(start)
            .ok_or(WireError::Invalid("completion outside the line"))?;
        encode(&CCommandSuggestions::new(
            VarInt(self.id),
            units(before),
            units(replaced),
            offers
                .iter()
                .map(|(text, about)| {
                    let about = TextComponent::text((*about).to_owned());
                    CommandSuggestion::new((*text).to_owned(), Some(about))
                })
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::java::client::play::CCommands;

    use super::*;

    fn literal(name: &str, children: Vec<i32>) -> ProtoNode<'_> {
        ProtoNode {
            children: children.into_iter().map(VarInt).collect(),
            node_type: ProtoNodeType::Literal {
                name,
                is_executable: true,
                redirect_target: None,
                restricted: false,
            },
        }
    }

    fn tree(commands: &[&str], own: bool) -> Vec<u8> {
        let known = commands.len() as i32;
        let mut children: Vec<_> = (1..=known).collect();
        if own {
            children.push(known + 1);
        }
        let mut nodes = vec![ProtoNode {
            children: children.into_iter().map(VarInt).collect(),
            node_type: ProtoNodeType::Root,
        }];
        nodes.extend(commands.iter().map(|&name| literal(name, vec![])));
        if own {
            nodes.push(literal("play", vec![known + 2]));
            nodes.push(ProtoNode {
                children: Box::new([]),
                node_type: ProtoNodeType::Argument {
                    name: "game",
                    is_executable: true,
                    redirect_target: None,
                    parser: ArgumentType::String(StringProtoArgBehavior::GreedyPhrase),
                    override_suggestion_type: Some(SuggestionProviders::AskServer),
                    restricted: false,
                },
            });
        }
        encode(&CCommands::new(nodes.into(), VarInt(0))).unwrap()
    }

    #[test]
    fn the_command_joins_a_tree_as_if_the_server_had_sent_it() {
        let many: Vec<String> = (0..200).map(|i| format!("command{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        for commands in [&[][..], &["help", "me"], &many] {
            let changed = with_command(&tree(commands, false), "play", Some("game")).unwrap();
            assert_eq!(changed, Some(tree(commands, true)));
        }
    }

    #[test]
    fn a_command_without_an_argument_is_one_node() {
        let changed = with_command(&tree(&["help"], false), "lobby", None).unwrap();
        assert_eq!(changed, Some(tree(&["help", "lobby"], false)));
        let both = with_command(&changed.unwrap(), "play", Some("game")).unwrap();
        assert_eq!(both, Some(tree(&["help", "lobby"], true)));
    }

    #[test]
    fn other_packets_and_unknown_trees_stay_as_they_are() {
        let chat = crate::limbo::status("Hello").unwrap();
        assert_eq!(with_command(&chat, "play", Some("game")).unwrap(), None);
        // The root is the second node here.
        let nodes = vec![
            literal("help", vec![]),
            ProtoNode {
                children: Box::new([VarInt(0)]),
                node_type: ProtoNodeType::Root,
            },
        ];
        let turned = encode(&CCommands::new(nodes.into(), VarInt(1))).unwrap();
        assert_eq!(with_command(&turned, "play", Some("game")).unwrap(), None);
        let mut cut = tree(&["help"], false);
        cut.truncate(3);
        assert!(!matches!(
            with_command(&cut, "play", Some("game")),
            Ok(Some(_))
        ));
    }

    #[test]
    fn completions_replace_the_rest_of_the_line() {
        let asked = crate::serverbound::completion(7, "/play ä𝄞").unwrap();
        let request = completion(&asked).unwrap().unwrap();
        assert_eq!((request.id, request.line), (7, "/play ä𝄞"));
        let answer = request.answer(6, &[("hill", "Hill")]).unwrap();
        let mut rest = answer.as_slice();
        let mut next = || read_varint(&mut rest).unwrap();
        assert_eq!(next(), clientbound::play::COMMAND_SUGGESTIONS);
        // Request, start, length in UTF-16 units and the number of offers.
        assert_eq!([next(), next(), next(), next()], [7, 6, 3, 1]);
        let read = crate::decode_play(&answer).unwrap();
        assert_eq!(read, crate::PlayPacket::Completions(vec!["hill".into()]));
        assert!(request.answer(7, &[]).is_err());
        let chat = crate::serverbound::command("play").unwrap();
        assert_eq!(completion(&chat).unwrap(), None);
    }
}
