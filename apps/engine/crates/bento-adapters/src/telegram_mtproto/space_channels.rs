//! The two channels of a shared space as they look in Telegram (architecture `shared-spaces.md` § Telegram layout),
//! for the MTProto and the fake transport.
//!
//! The space name never appears here: titles are fixed and the description only carries the space id.

use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::spaces::is_shared_space_id;
use bento_domain::vault::VaultLayout;

pub const SPACE_ABOUT_NOTICE: &str = "Espacio compartido de Bento. No borres ni edites estos mensajes. bentocloud.app";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceChannel {
    Files,
    Sync,
}

impl SpaceChannel {
    pub const ALL: [Self; 2] = [Self::Files, Self::Sync];

    pub fn title(self) -> &'static str {
        match self {
            Self::Files => "Bento · Compartido · Archivos",
            Self::Sync => "Bento · Compartido · Sync",
        }
    }

    pub fn marker(self, space_id: &str) -> String {
        match self {
            Self::Files => format!("bento:v1:space-files:{space_id}"),
            Self::Sync => format!("bento:v1:space-sync:{space_id}"),
        }
    }

    pub fn about(self, space_id: &str) -> String {
        format!("{}\n{SPACE_ABOUT_NOTICE}", self.marker(space_id))
    }

    /// The channel of `space_id` a description belongs to.
    pub fn of_about(about: &str, space_id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|channel| {
            let marker = channel.marker(space_id);
            about.lines().any(|line| line.trim() == marker)
        })
    }
}

pub fn space_layout(space_id: &str, files_channel_id: i64, sync_channel_id: i64) -> VaultLayout {
    VaultLayout {
        vault_id: space_id.to_string(),
        files_channel_id,
        sync_channel_id,
        inbox_channel_id: 0,
    }
}

pub fn check_space_id(space_id: &str) -> Result<(), DomainError> {
    if is_shared_space_id(space_id) {
        return Ok(());
    }
    Err(DomainError::validation_failed(
        "Shared space ids look like spc_<id>",
        details! {"space_id" => space_id},
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::vault::{VAULT_TITLE_PREFIX, parse_channel_marker};

    const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
    const OTHER: &str = "spc_AAAAAAAAAAAAAAAAAAAAAB";

    #[test]
    fn descriptions_name_their_space_and_are_not_vault_channels() {
        assert_eq!(
            SpaceChannel::Files.about(SPACE),
            format!(
                "bento:v1:space-files:{SPACE}\nEspacio compartido de Bento. No borres ni edites estos mensajes. \
                 bentocloud.app"
            )
        );
        for channel in SpaceChannel::ALL {
            let about = channel.about(SPACE);
            assert_eq!(SpaceChannel::of_about(&about, SPACE), Some(channel));
            assert_eq!(SpaceChannel::of_about(&about, OTHER), None);
            assert_eq!(parse_channel_marker(&about), None);
            assert!(channel.title().starts_with(VAULT_TITLE_PREFIX));
        }
        assert_eq!(SpaceChannel::of_about("hola", SPACE), None);
    }

    #[test]
    fn only_shared_space_ids_are_accepted() {
        assert!(check_space_id(SPACE).is_ok());
        assert_eq!(check_space_id("vlt_demo").unwrap_err().code, "validation_failed");
    }
}
