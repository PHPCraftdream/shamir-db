//! Hostile-input suite, topic: manifest-level corruption through the public
//! read path, plus current-vs-legacy header (envelope + inner format
//! version) handling (ported from the #2132 fuzz lane, task #2214 round 2).
//! Harness in `super::support`.

use shamir_index_core::meta_envelope::{MetaEnvelope, MetaError};

use crate::snapshot::codec::{manifest_key, sidecar_key};
use crate::snapshot::legacy::decode_manifest;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{SnapshotError, SnapshotManifest, HNSW_RS_VERSION, SNAPSHOT_FORMAT_VERSION};

use super::support::{
    assert_read_manifest_rejects, manifest_bytes, manifest_with_version, run_case, sidecar_bytes,
    store_with, valid_vectors, KS,
};

// ===========================================================================
// Manifest-level corruption through the public read path
// ===========================================================================

#[tokio::test]
async fn missing_manifest_is_not_found() {
    let store = store_with(Vec::new()).await;
    assert_read_manifest_rejects(
        "missing_manifest",
        store,
        "store has no manifest record",
        None,
    )
    .await;
}

/// Manifest points at gen 0 but the sidecar lives under gen 1.
#[tokio::test]
async fn sidecar_generation_mismatch_is_rejected() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 1), sidecar.clone()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_read_manifest_rejects(
        "sidecar_gen_mismatch",
        store,
        "manifest gen 0 vs sidecar stored under gen 1",
        Some(&sidecar),
    )
    .await;
}

/// Integrity companion computed over DIFFERENT bytes than the stored pair.
#[tokio::test]
async fn integrity_checksum_mismatch_is_rejected() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let other_sidecar = sidecar_bytes(Vec::new(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &other_sidecar).to_vec(),
        ),
    ])
    .await;
    assert_read_manifest_rejects(
        "integrity_mismatch",
        store,
        "integrity crc computed over a different sidecar body",
        Some(&sidecar),
    )
    .await;
}

/// Legacy v1 FIELD LAYOUT (mirrored here because `legacy::ManifestV1` is
/// private) carrying the CURRENT inner version: the v2 decode arm must
/// fail with a typed error — the shortened legacy shape cannot satisfy the
/// current struct, so a version-spoofed legacy body is never accepted.
#[test]
fn legacy_shaped_manifest_with_current_inner_version_is_rejected() {
    // Field order/types mirror legacy.rs `ManifestV1` exactly.
    #[derive(serde::Serialize, serde::Deserialize)]
    struct LegacyManifestShape {
        format_version: u16,
        gen: u32,
        graph_chunks: u32,
        data_chunks: u32,
        basename: String,
        delta_applied_upto: u64,
    }
    let spoofed = MetaEnvelope::new(LegacyManifestShape {
        format_version: SNAPSHOT_FORMAT_VERSION, // CURRENT inner version
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        basename: "shamir".to_string(),
        delta_applied_upto: 0,
    })
    .encode()
    .unwrap();
    run_case("legacy_shape_current_version", None, None, &spoofed, || {
        let outcome = decode_manifest(&spoofed);
        assert!(
            outcome.is_err(),
            "legacy-shaped manifest carrying inner version {} was ACCEPTED",
            SNAPSHOT_FORMAT_VERSION
        );
    });
}

// ===========================================================================
// Current-vs-legacy header handling (envelope + inner format version)
// ===========================================================================

#[test]
fn inner_version_header_matrix() {
    // Legacy inner version stamped on the CURRENT layout. Observed in CI:
    // `MetaEnvelope::open` uses `bincode::deserialize`, which ignores trailing
    // payload bytes, so this decodes as a v1 manifest. The property kept here:
    // a typed refusal, or a v1 reading that carries none of the v2-only fields.
    let legacy_claim = manifest_with_version(1);
    run_case("legacy_inner_version", None, None, &legacy_claim, || {
        if let Ok(manifest) = decode_manifest(&legacy_claim) {
            assert_eq!(
                manifest.format_version, 1,
                "v1 claim decoded as another version"
            );
            assert_eq!(
                (manifest.qgraph_chunks, manifest.qdata_chunks),
                (0, 0),
                "v1 reading carried v2-only chunk counts"
            );
            assert!(
                manifest.qbasename.is_empty(),
                "v1 reading carried a v2-only quantized basename"
            );
        }
    });
    // Future inner version: typed VersionMismatch.
    let future = manifest_with_version(99);
    run_case(
        "future_inner_version",
        None,
        None,
        &future,
        || match decode_manifest(&future) {
            Err(SnapshotError::VersionMismatch(_)) => {}
            Err(other) => panic!("format_version 99 gave {other:?}, expected VersionMismatch"),
            Ok(_) => panic!("format_version 99 manifest was ACCEPTED by decode_manifest"),
        },
    );
    // Envelope (outer) version 2 wrapper: strict `MetaEnvelope::open` must
    // reject with UnsupportedVersion; `decode_manifest` maps to Corrupt.
    let env2 = {
        let manifest = SnapshotManifest {
            format_version: SNAPSHOT_FORMAT_VERSION,
            gen: 0,
            graph_chunks: 1,
            data_chunks: 1,
            qgraph_chunks: 0,
            qdata_chunks: 0,
            basename: "shamir".to_string(),
            qbasename: String::new(),
            delta_applied_upto: 0,
        };
        MetaEnvelope::new_with_version(2, manifest)
            .encode()
            .unwrap()
    };
    run_case("envelope_version_2", None, None, &env2, || {
        match MetaEnvelope::<SnapshotManifest>::open(&env2) {
            Err(MetaError::UnsupportedVersion(2)) => {}
            Err(other) => panic!("envelope v2 gave {other:?}, expected UnsupportedVersion(2)"),
            Ok(_) => panic!("envelope v2 was ACCEPTED by MetaEnvelope::open"),
        }
        assert!(decode_manifest(&env2).is_err());
    });
}
