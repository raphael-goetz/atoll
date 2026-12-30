//! The managed proxy consumes slash commands itself. Give the client only
//! the roots and arguments it can use on that connection.

use std::io;

use pumpkin_protocol::{
    bedrock::client::{
        CAvailableCommands, CommandData, CommandPermissionLevel, OverloadData, ParamData,
        SoftEnumData,
        arg_flags::{ARG_FLAG_SOFT_ENUM, ARG_FLAG_VALID},
        arg_types::{ARG_TYPE_RAW_TEXT, ARG_TYPE_TARGET},
    },
    packet::Packet,
};

use super::{encode, split};

/// Arguments for one command. A target lets Minecraft suggest visible players.
#[derive(Clone, Copy)]
pub enum Arguments<'a> {
    /// No arguments.
    Empty,
    /// All remaining words.
    Text(&'static str),
    /// May also be invoked without arguments.
    Optional(&'static str),
    /// A player name followed by a message or reason.
    PlayerText(&'static str),
    /// Suggest a first argument without restricting it. The optional second
    /// argument can contain spaces, such as a party chat message.
    Choices(&'static str, &'a [&'a str], Option<&'static str>),
    /// Include the recipient's pending invitations in the answer suggestions.
    Party {
        /// Actions available even without a pending offer.
        actions: &'a [&'a str],
        /// Exact IDs from this player's private inbox.
        invitations: &'a [String],
    },
}

/// The engine advertises other commands which the proxy cannot forward.
pub fn is_command_list(packet: &[u8]) -> bool {
    split(packet).is_ok_and(|(id, _)| id == CAvailableCommands::PACKET_ID)
}

/// Use the ordinary Bedrock command palette for completion as the player types.
pub fn command_list(verbs: &[(&str, Arguments<'_>)]) -> io::Result<Vec<u8>> {
    let param = |name: &str, kind, is_optional| ParamData {
        name: name.into(),
        parse_symbol: ARG_FLAG_VALID | kind,
        is_optional,
        options: 0,
    };
    let mut soft_enums = Vec::new();
    let mut suggest = |label: &str, key: &str, options, optional| {
        let index = soft_enums.len() as u32;
        soft_enums.push(SoftEnumData {
            enum_name: format!("atoll_{key}"),
            enum_options: options,
        });
        param(label, ARG_FLAG_SOFT_ENUM | index, optional)
    };
    let strings = |values: &[&str]| values.iter().copied().map(String::from).collect::<Vec<_>>();
    let commands = verbs
        .iter()
        .map(|(name, arguments)| {
            let mut overloads = Vec::new();
            let parameter_data = match *arguments {
                Arguments::Empty => Vec::new(),
                Arguments::Optional(arg) => vec![param(arg, ARG_TYPE_RAW_TEXT, true)],
                Arguments::Text(arg) => vec![param(arg, ARG_TYPE_RAW_TEXT, false)],
                Arguments::PlayerText(arg) => vec![
                    param("player", ARG_TYPE_TARGET, false),
                    param(arg, ARG_TYPE_RAW_TEXT, false),
                ],
                Arguments::Choices(arg, choices, tail) => {
                    let mut args = vec![suggest(arg, name, strings(choices), true)];
                    if let Some(tail) = tail {
                        args.push(param(tail, ARG_TYPE_RAW_TEXT, true));
                    }
                    args
                }
                Arguments::Party {
                    actions,
                    invitations,
                } => {
                    if !invitations.is_empty() {
                        // Keep the free-text overload for multi-word party chat.
                        overloads.push(OverloadData {
                            is_chaining: false,
                            parameter_data: vec![
                                suggest(
                                    "action",
                                    "party_reply",
                                    strings(&["accept", "decline"]),
                                    false,
                                ),
                                suggest("invitation", "invitation", invitations.to_vec(), false),
                            ],
                        });
                    }
                    vec![
                        suggest("action", name, strings(actions), true),
                        param("details", ARG_TYPE_RAW_TEXT, true),
                    ]
                }
            };
            overloads.push(OverloadData {
                is_chaining: false,
                parameter_data,
            });
            CommandData {
                name: (*name).into(),
                description: String::new(),
                flags: 0,
                permission_level: CommandPermissionLevel::Any.into(),
                alias_enum: -1,
                command_data_chained_subcommand_indexes: Vec::new(),
                overloads,
            }
        })
        .collect();
    encode(&CAvailableCommands {
        commands,
        enum_values: Vec::new(),
        chained_subcommand_values: Vec::new(),
        post_fixes: Vec::new(),
        enum_data: Vec::new(),
        chained_subcommand_data: Vec::new(),
        soft_enums,
        constraints: Vec::new(),
    })
}
