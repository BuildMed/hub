//! A test-only stand-in for `hub-publish` (#10): it turns files into ADR 0002
//! chunks and a build descriptor. It cuts fixed-size chunks rather than
//! FastCDC ones, because chunking is the publisher's choice and the engine
//! never re-chunks. Each chunk is zstd level 3, or raw when that doesn't
//! shrink it, and is stored under `chunks/<decoded BLAKE3>`; the descriptor is
//! stored under `descriptors/<its BLAKE3>`.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

pub struct TestFile {
    pub path: String,
    pub bytes: Vec<u8>,
    pub executable: bool,
    /// ADR 0002's `size-only` flag (declared large media).
    pub size_only: bool,
}

pub fn file(path: &str, bytes: Vec<u8>) -> TestFile {
    TestFile {
        path: path.to_owned(),
        bytes,
        executable: false,
        size_only: false,
    }
}

/// Bytes that zstd can't shrink, made from a label.
pub fn noise(label: &str, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(label.as_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

/// Bytes that compress well.
pub fn text(label: &str, len: usize) -> Vec<u8> {
    label.bytes().cycle().take(len).collect()
}

pub struct Published {
    pub descriptor: Vec<u8>,
    /// Object key to stored bytes.
    pub objects: BTreeMap<String, Vec<u8>>,
    pub files: Vec<TestFile>,
}

impl Published {
    pub fn descriptor_hex(&self) -> String {
        blake3::hash(&self.descriptor).to_hex().to_string()
    }

    pub fn descriptor_key(&self) -> String {
        format!("descriptors/{}", self.descriptor_hex())
    }

    /// Every chunk object's key, in key order.
    pub fn chunk_keys(&self) -> Vec<String> {
        self.objects
            .keys()
            .filter(|k| k.starts_with("chunks/"))
            .cloned()
            .collect()
    }

    pub fn write_to(&self, root: &Path) {
        for (key, bytes) in &self.objects {
            let path = root.join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }
}

/// Publishes `files` with chunks of at most `chunk_len` bytes.
/// The launch entry is the first executable file; if none is marked, the
/// first file is made executable.
pub fn publish(files: Vec<TestFile>, chunk_len: usize) -> Published {
    publish_entry(files, chunk_len, json!({}))
}

/// As [`publish`], with `extra` merged into the descriptor's `entry` (its
/// `arguments` and `working_directory`).
pub fn publish_entry(mut files: Vec<TestFile>, chunk_len: usize, extra: Value) -> Published {
    if !files.iter().any(|f| f.executable) {
        files[0].executable = true;
    }
    let mut objects = BTreeMap::new();
    let mut entries = Vec::new();
    for f in &files {
        let mut chunks = Vec::new();
        for piece in f.bytes.chunks(chunk_len) {
            let (codec, stored) = encode(piece);
            let digest = blake3::hash(piece).to_hex().to_string();
            chunks.push(json!({
                "blake3": digest,
                "length": piece.len(),
                "codec": codec,
                "encoded_length": stored.len(),
            }));
            objects.insert(format!("chunks/{digest}"), stored);
        }
        let mut entry = json!({
            "path": f.path,
            "length": f.bytes.len(),
            "blake3": blake3::hash(&f.bytes).to_hex().to_string(),
            "chunks": chunks,
        });
        if f.executable {
            entry["executable"] = json!(true);
        }
        if f.size_only {
            entry["size_only"] = json!(true);
        }
        entries.push(entry);
    }
    let mut entry = json!({ "executable": files.iter().find(|f| f.executable).unwrap().path });
    for (k, v) in extra.as_object().expect("an object") {
        entry[k] = v.clone();
    }
    let descriptor = serde_json::to_vec_pretty(&json!({
        "schema": 1,
        "container_mode": "full-hash",
        "entry": entry,
        "files": entries,
    }))
    .unwrap();
    let key = format!("descriptors/{}", blake3::hash(&descriptor).to_hex());
    objects.insert(key, descriptor.clone());
    Published {
        descriptor,
        objects,
        files,
    }
}

/// zstd level 3, or raw when compressing doesn't shrink the chunk.
pub fn encode(piece: &[u8]) -> (&'static str, Vec<u8>) {
    let packed = zstd::bulk::compress(piece, 3).unwrap();
    if packed.len() < piece.len() {
        ("zstd", packed)
    } else {
        ("raw", piece.to_vec())
    }
}

/// The record's `descriptor` field for this publication.
pub fn descriptor_ref(p: &Published) -> Value {
    json!({ "blake3": p.descriptor_hex(), "size": p.descriptor.len() })
}
