//! The checked-in test vectors (ADR 0002): one release record and the build
//! descriptor it names. Expected values are read off the vector files by hand.

use hub_engine::descriptor::{BuildDescriptor, Codec, ContainerMode};
use hub_engine::record::{Arch, Os, Position, ReleaseRecord};

const RECORD: &[u8] = include_bytes!("vectors/release-record.json");
const DESCRIPTOR: &[u8] = include_bytes!("vectors/build-descriptor.json");

#[test]
fn the_record_vector_parses_to_its_fields() {
    let record = ReleaseRecord::parse(RECORD).unwrap();
    assert_eq!(record.product().as_str(), "hub-test-app");
    assert_eq!(record.channel().as_str(), "stable");
    assert_eq!(record.os(), Os::Windows);
    assert_eq!(record.arch(), Arch::X86_64);
    assert_eq!(record.build_id().as_str(), "2026.12.18-0001");
    assert_eq!(record.version(), "0.1.0 (first test build)");
    assert_eq!(record.key_id().to_string(), "8F2A1C3D4E5B6A79");
    assert_eq!(
        record.position(),
        Position {
            epoch: 1,
            sequence: 3
        }
    );
    assert_eq!(record.issued_at(), 1_797_552_000);
    assert_eq!(record.expires_at(), 1_798_156_800);
    assert_eq!(record.min_hub_version().to_string(), "0.1.0");
    assert_eq!(record.descriptor().size, 1615);
}

#[test]
fn the_record_names_the_descriptor_vector_by_digest_and_size() {
    let record = ReleaseRecord::parse(RECORD).unwrap();
    assert_eq!(record.descriptor().size, DESCRIPTOR.len() as u64);
    assert_eq!(
        record.descriptor().blake3.to_string(),
        blake3::hash(DESCRIPTOR).to_hex().as_str()
    );
}

#[test]
fn the_descriptor_vector_parses_with_offsets_from_lengths() {
    let descriptor = BuildDescriptor::parse(DESCRIPTOR).unwrap();
    assert_eq!(descriptor.container_mode(), ContainerMode::FullHash);

    let entry = descriptor.entry();
    assert_eq!(entry.executable().as_str(), "Windows/HubTestApp.exe");
    assert_eq!(entry.arguments(), ["--launched-by-hub"]);
    assert_eq!(
        entry.working_directory().map(|p| p.as_str()),
        Some("Windows")
    );

    let files = descriptor.files();
    assert_eq!(files.len(), 3);

    let exe = &files[0];
    assert_eq!(exe.path().as_str(), "Windows/HubTestApp.exe");
    assert_eq!(exe.length(), 1_310_720);
    assert!(exe.executable());
    assert!(!exe.size_only());
    let chunks = exe.chunks();
    assert_eq!((chunks[0].offset(), chunks[0].length()), (0, 1_048_576));
    assert_eq!(
        (chunks[0].codec(), chunks[0].encoded_length()),
        (Codec::Zstd, 412_873)
    );
    assert_eq!(
        (chunks[1].offset(), chunks[1].length()),
        (1_048_576, 262_144)
    );
    assert_eq!(
        (chunks[1].codec(), chunks[1].encoded_length()),
        (Codec::Raw, 262_144)
    );
    assert_eq!(
        chunks[1].blake3().to_string(),
        "f9e8d7c6b5a4938271605f4e3d2c1b0af9e8d7c6b5a4938271605f4e3d2c1b0a"
    );

    let movie = &files[1];
    assert!(movie.size_only());
    assert_eq!(movie.chunks()[1].offset(), 4_194_304);

    let empty = &files[2];
    assert_eq!(empty.length(), 0);
    assert!(empty.chunks().is_empty());
    assert_eq!(
        empty.blake3().to_string(),
        blake3::hash(b"").to_hex().as_str()
    );

    assert_eq!(descriptor.total_length(), 1_310_720 + 5_242_880);
}
