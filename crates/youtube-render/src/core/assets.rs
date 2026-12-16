use std::borrow::Cow;

use anyhow::Result;
use gpui_kit::{component::IconNamed, AssetSource, SharedString};

#[cfg(test)]
#[path = "assets_test.rs"]
mod assets_test;

macro_rules! define_icons {
  ($($variant:ident => $file:literal),* $(,)?) => {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum IconName {
      $($variant,)*
    }

    impl IconName {
      pub fn path(self) -> &'static str {
        match self {
          $(Self::$variant => concat!("icons/", $file),)*
        }
      }
    }

    static ICON_BYTES: &[(IconName, &[u8])] = &[
      $((
        IconName::$variant,
        include_bytes!(concat!("../../assets/icons/", $file)).as_slice(),
      ),)*
    ];
  };
}

define_icons! {
  Settings => "settings.svg",
  ChevronUp => "chevron-up.svg",
  ArrowUp => "arrow-up.svg",
  ArrowDown => "arrow-down.svg",
  Delete => "delete.svg",
  ExternalLink => "external-link.svg",
  FolderOpen => "folder-open.svg",
  Check => "check.svg",
  Plus => "plus.svg",
  Play => "play.svg",
  Stop => "stop.svg",
}

impl IconNamed for IconName {
  fn path(self) -> SharedString {
    SharedString::from(self.path())
  }
}

pub struct EmbedAssets;

impl AssetSource for EmbedAssets {
  fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
    Ok(
      ICON_BYTES
        .iter()
        .find(|(icon, _)| icon.path() == path)
        .map(|(_, bytes)| Cow::Borrowed(*bytes)),
    )
  }

  fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
    Ok(
      ICON_BYTES
        .iter()
        .map(|(icon, _)| IconNamed::path(*icon))
        .collect(),
    )
  }
}
