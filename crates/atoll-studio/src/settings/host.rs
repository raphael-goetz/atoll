//! Facts about the host that a command or a form in Studio starts from. The
//! server tells them only to people who run the installation.
use serde::Deserialize;

/// Where this installation keeps its data.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct DataFolder {
    pub path: String,
    /// The folder every command uses without `--data-dir`.
    pub default: bool,
}

impl DataFolder {
    /// The option a command needs to use this folder, with a space in front,
    /// or nothing for the default folder.
    pub(crate) fn option(&self) -> String {
        if self.default {
            String::new()
        } else {
            format!(" --data-dir '{}'", self.path.replace('\'', "'\\''"))
        }
    }
}

/// A folder that fits the backups of this installation.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Suggestion {
    pub path: String,
    pub other_disk: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_name_the_folder_only_when_it_is_not_the_default() {
        let folder = |path: &str, default| DataFolder {
            path: path.into(),
            default,
        };
        assert_eq!(folder("/home/sam/.atoll/control", true).option(), "");
        assert_eq!(
            folder("/srv/sam's worlds", false).option(),
            " --data-dir '/srv/sam'\\''s worlds'"
        );
    }
}
