//! The products shown in the rail. What each one is doing comes from the hub
//! (`install::Hub`); this is only what they are called and look like.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Product {
    /// The ID the hub knows it by.
    pub id: &'static str,
    /// Stable key, used in element IDs and CSS modifiers.
    pub key: &'static str,
    pub name: &'static str,
    pub short_name: &'static str,
    pub tagline: &'static str,
    /// The line beside the action button before it is installed.
    pub meta: &'static str,
    /// What the PC needs, shown before installing.
    pub needs: &'static [Need],
}

/// One thing a product needs from the PC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Need {
    pub text: &'static str,
    /// The hub checks this one and refuses to install without it. The rest
    /// are for the player to judge.
    pub checked: bool,
}

/// MedSim is the flagship, so it comes first.
pub static PRODUCTS: [Product; 2] = [
    Product {
        id: "medsim",
        key: "medsim",
        name: "MedSim",
        short_name: "MedSim",
        tagline: "Practise laparoscopic surgery on your own PC.",
        meta: "For 64-bit Windows",
        needs: &[
            Need {
                text: "64-bit Windows",
                checked: false,
            },
            Need {
                text: "A processor with AVX2 and FMA",
                checked: true,
            },
            Need {
                text: "A graphics card that supports Vulkan. Tested on NVIDIA RTX 3070 and 5070 Ti so far.",
                checked: false,
            },
        ],
    },
    Product {
        id: "hub-test-app",
        key: "test-app",
        name: "Hub Test App",
        short_name: "Test App",
        tagline: "A tiny product that proves the hub can install, update, verify and launch.",
        meta: "For 64-bit Windows · For testers",
        needs: &[],
    },
];

/// A product's name for its ID, or the ID itself.
pub fn name(id: &str) -> String {
    PRODUCTS
        .iter()
        .find(|p| p.id == id)
        .map_or_else(|| id.to_owned(), |p| p.name.to_owned())
}
