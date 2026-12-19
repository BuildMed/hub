//! The products shown in the rail. Static until the engine reads release records.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// Shown, but not installable yet (MedSim in milestone 1).
    ComingSoon,
    /// Installable through the hub.
    Installable,
}

#[derive(Clone, Copy, Debug)]
pub struct Product {
    /// Stable key, used in element IDs and CSS modifiers.
    pub key: &'static str,
    pub name: &'static str,
    pub short_name: &'static str,
    pub tagline: &'static str,
    /// The line under the action button.
    pub meta: &'static str,
    pub status: Status,
}

pub const PRODUCTS: [Product; 2] = [
    Product {
        key: "medsim",
        name: "MedSim",
        short_name: "MedSim",
        tagline: "Practise laparoscopic surgery on your own PC.",
        meta: "Windows · After milestone 1",
        status: Status::ComingSoon,
    },
    Product {
        key: "test-app",
        name: "Hub Test App",
        short_name: "Test App",
        tagline: "A tiny product that proves the hub can install, update, verify and launch.",
        meta: "Windows · For testers",
        status: Status::Installable,
    },
];
