use buildmed_hub_worker::pass;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::process::Command;

#[derive(Deserialize)]
struct Vectors {
    keys: BTreeMap<String, String>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    pass: String,
    product: String,
    track: String,
    now: u64,
    accept: bool,
}

#[test]
fn portal_vectors() {
    // The original generator's JSON can also be checked directly, without
    // copying a checkout, credentials or test tokens into the source tree.
    let bytes = if let Some(path) = std::env::var_os("HUB_PASS_VECTORS") {
        std::fs::read(path).unwrap()
    } else {
        let output = match Command::new("node").arg("tests/vectors.mjs").output() {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Skipping portal vectors because Node is missing from PATH");
                return;
            }
            Err(e) => panic!("could not start Node: {e}"),
        };
        assert!(output.status.success(), "generating pass vectors");
        output.stdout
    };
    let vectors: Vectors = serde_json::from_slice(&bytes).unwrap();
    assert!(!vectors.cases.is_empty());
    for c in vectors.cases {
        let object = format!("releases/{}/{}/release.json", c.product, c.track);
        let accepted = pass::verify(&c.pass, c.now, |kid| vectors.keys.get(kid).cloned())
            .and_then(|scope| scope.access(&object))
            .is_some();
        assert_eq!(accepted, c.accept, "{}", c.name);
    }
}
