//! What each key may sign. A release key signs one channel, and which one is
//! decided here, not by whoever runs the tool.

/// The four keys (ADR 0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Signs root metadata, which says which release keys hubs accept.
    Root,
    /// Signs Release builds.
    Stable,
    /// Signs Development builds, unattended.
    Development,
    /// Signs the hub's own updates (Tauri's updater).
    Updater,
}

impl Role {
    pub const ALL: [Self; 4] = [Self::Root, Self::Stable, Self::Development, Self::Updater];
    /// The keys a root lists as epochs, in the order they are numbered.
    pub const RELEASE: [Self; 2] = [Self::Stable, Self::Development];

    pub fn name(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Stable => "stable",
            Self::Development => "development",
            Self::Updater => "updater",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name() == name)
    }

    /// The only channel this key may ever be authorised for (ADR 0005, "One
    /// key per channel"). There is no option to name another.
    pub fn channel(self) -> Option<&'static str> {
        match self {
            Self::Stable => Some("stable"),
            Self::Development => Some("development"),
            Self::Root | Self::Updater => None,
        }
    }

    /// Its public key's file in the repo's `keys/` folder.
    pub fn public_file(self) -> &'static str {
        match self {
            Self::Root => "product-root.pub",
            Self::Stable => "release-stable.pub",
            Self::Development => "release-development.pub",
            Self::Updater => "tauri-updater.pub",
        }
    }

    /// Its 1Password item. The key ID makes the title unique and lets the
    /// public files say which item to open.
    pub fn title(self, key_id: &str) -> String {
        format!("{}{key_id}", self.title_start())
    }

    fn title_start(self) -> String {
        format!("BuildMed Hub {} key ", self.name())
    }

    /// Whether an item's title is a signing key's.
    pub fn is_title(title: &str) -> bool {
        Self::ALL
            .iter()
            .any(|r| title.starts_with(&r.title_start()))
    }
}
