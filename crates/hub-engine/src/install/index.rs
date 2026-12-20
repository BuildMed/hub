//! The Hub index, `state\index\index.json` (ADR 0004, "The Hub index"): every
//! known Library and the products in them. Any user can write it, so it is a
//! cache, never evidence: when it is missing, a link or unparseable it is rebuilt from the
//! `receipt.json` files in the known Libraries.

use serde::{Deserialize, Serialize};

use super::receipt::check_stored_text;
use crate::error::{DocumentError, Problem, Versioned, invalid, parse_json};
use crate::id::{BuildId, ProductId};

pub const INDEX_FILE: &str = "index.json";
pub const INDEX_SCHEMA: u64 = 1;
pub const MAX_INDEX_LEN: usize = 4 * 1024 * 1024;
/// The most Libraries, and the most products, one index holds.
pub const MAX_INDEX_ENTRIES: usize = 4096;

/// One installed product, as its receipt said when it was indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedProduct {
    pub product: ProductId,
    /// The Library's canonical path.
    pub library: String,
    pub build: BuildId,
    pub volume: String,
}

/// The Hub index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubIndex {
    libraries: Vec<String>,
    products: Vec<IndexedProduct>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndex {
    schema: u64,
    libraries: Vec<String>,
    products: Vec<RawProduct>,
}

impl Versioned for RawIndex {
    fn schema(&self) -> u64 {
        self.schema
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProduct {
    product: String,
    library: String,
    build: String,
    volume: String,
}

impl HubIndex {
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawIndex = parse_json(bytes, MAX_INDEX_LEN, INDEX_SCHEMA)?;
        if raw.libraries.len() > MAX_INDEX_ENTRIES || raw.products.len() > MAX_INDEX_ENTRIES {
            return Err(invalid("products", Problem::OutOfRange));
        }
        let mut index = Self::default();
        for (i, library) in raw.libraries.into_iter().enumerate() {
            check_stored_text(&format!("libraries[{i}]"), &library)?;
            if index.libraries.contains(&library) {
                return Err(invalid(format!("libraries[{i}]"), Problem::Duplicate));
            }
            index.libraries.push(library);
        }
        for (i, p) in raw.products.into_iter().enumerate() {
            let field = |name: &str| format!("products[{i}].{name}");
            check_stored_text(&field("library"), &p.library)?;
            check_stored_text(&field("volume"), &p.volume)?;
            let product = ProductId::parse(&p.product).map_err(|e| invalid(field("product"), e))?;
            if index.product(&product).is_some() {
                return Err(invalid(field("product"), Problem::Duplicate));
            }
            if !index.libraries.contains(&p.library) {
                return Err(invalid(field("library"), Problem::NotListed));
            }
            index.products.push(IndexedProduct {
                product,
                library: p.library,
                build: BuildId::parse(&p.build).map_err(|e| invalid(field("build"), e))?,
                volume: p.volume,
            });
        }
        Ok(index)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let raw = RawIndex {
            schema: INDEX_SCHEMA,
            libraries: self.libraries.clone(),
            products: self
                .products
                .iter()
                .map(|p| RawProduct {
                    product: p.product.to_string(),
                    library: p.library.clone(),
                    build: p.build.to_string(),
                    volume: p.volume.clone(),
                })
                .collect(),
        };
        let mut bytes = serde_json::to_vec_pretty(&raw).expect("an index always serialises");
        bytes.push(b'\n');
        bytes
    }

    /// Every known Library's canonical path, in the order they were added.
    pub fn libraries(&self) -> &[String] {
        &self.libraries
    }

    /// Every indexed product, in the order they were added.
    pub fn products(&self) -> &[IndexedProduct] {
        &self.products
    }

    pub fn product(&self, id: &ProductId) -> Option<&IndexedProduct> {
        self.products.iter().find(|p| &p.product == id)
    }

    /// Adds a Library if it isn't listed yet.
    pub fn add_library(&mut self, library: &str) {
        if !self.libraries.iter().any(|l| l == library) {
            self.libraries.push(library.to_owned());
        }
    }

    /// Records a product, replacing any earlier entry for the same ID (a
    /// product is in one Library at a time). Its Library is added too.
    pub fn set_product(&mut self, entry: IndexedProduct) {
        self.add_library(&entry.library);
        match self
            .products
            .iter_mut()
            .find(|p| p.product == entry.product)
        {
            Some(p) => *p = entry,
            None => self.products.push(entry),
        }
    }

    /// Removes `id` from the index, keeping its Library listed. Returns
    /// whether an entry was removed.
    pub fn remove_product(&mut self, id: &ProductId) -> bool {
        let before = self.products.len();
        self.products.retain(|p| &p.product != id);
        self.products.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(id: &str, library: &str, build: &str) -> IndexedProduct {
        IndexedProduct {
            product: ProductId::parse(id).unwrap(),
            library: library.into(),
            build: BuildId::parse(build).unwrap(),
            volume: "0000000000000001".into(),
        }
    }

    #[test]
    fn an_index_round_trips_and_keeps_one_entry_per_product() {
        let mut index = HubIndex::default();
        index.add_library("/lib/a");
        index.set_product(product("medsim", "/lib/a", "v1"));
        index.set_product(product("hub-test-app", "/lib/b", "v1"));
        index.set_product(product("medsim", "/lib/a", "v2"));
        assert_eq!(index.libraries(), ["/lib/a", "/lib/b"]);
        assert_eq!(index.products().len(), 2);
        assert_eq!(
            index
                .product(&ProductId::parse("medsim").unwrap())
                .unwrap()
                .build
                .as_str(),
            "v2"
        );
        assert_eq!(HubIndex::parse(&index.to_bytes()).unwrap(), index);
        assert!(index.remove_product(&ProductId::parse("medsim").unwrap()));
        assert!(!index.remove_product(&ProductId::parse("medsim").unwrap()));
        assert_eq!(index.products().len(), 1);
        assert_eq!(index.libraries(), ["/lib/a", "/lib/b"]);
        assert_eq!(HubIndex::parse(&index.to_bytes()).unwrap(), index);
    }

    #[test]
    fn a_bad_index_is_refused() {
        let ok = serde_json::json!({
            "schema": 1,
            "libraries": ["/lib/a"],
            "products": [{"product": "medsim", "library": "/lib/a", "build": "v1", "volume": "1"}],
        });
        assert!(HubIndex::parse(&serde_json::to_vec(&ok).unwrap()).is_ok());
        let mut bad = Vec::new();
        let mut v = ok.clone();
        v["products"][0]["library"] = "/lib/unlisted".into();
        bad.push(v);
        let mut v = ok.clone();
        v["products"][0]["build"] = "..".into();
        bad.push(v);
        let mut v = ok.clone();
        v["libraries"] = serde_json::json!(["/lib/a", "/lib/a"]);
        bad.push(v);
        let mut v = ok.clone();
        let p = v["products"][0].clone();
        v["products"] = serde_json::json!([p.clone(), p]);
        bad.push(v);
        let mut v = ok.clone();
        v["schema"] = 2.into();
        bad.push(v);
        for v in bad {
            assert!(
                HubIndex::parse(&serde_json::to_vec(&v).unwrap()).is_err(),
                "{v}"
            );
        }
    }
}
