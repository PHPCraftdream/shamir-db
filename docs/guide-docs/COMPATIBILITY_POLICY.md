# Compatibility policy: observed facts and proposed guarantees

This page separates checked-in implementation facts from promises that remain owner decisions. An alpha version does not imply cross-version compatibility.

## Current implementation facts

### Release stages and wire-version negotiation

The workspace version in the release workflow is `0.1.0-alpha.1`. The workflow marks pushed `v*` releases as prereleases and checks Cargo workspace versions (`.github/workflows/release.yml:25–30,332–363`). The changelog says alpha-to-alpha compatibility is not guaranteed and no stable release has been published (`CHANGELOG.md:5–15`). The release workflow does not define an RC stage.

There are distinct protocol version axes:

- The authentication handshake server currently supports version 1 only (`SUPPORTED_HANDSHAKE_PROTO_VERSIONS`, `crates/server/shamir-sync/src/version.rs:25–38`). Unknown versions are rejected before Argon2id work (`version.rs:74–80`).
- The query language currently advertises version 4 (`CURRENT_QUERY_LANG_VERSION`, `crates/query/shamir-query-types/src/wire/db_message.rs:23–39`); the server supports `[4]` only (`SUPPORTED_QUERY_LANG_VERSIONS`, `crates/server/shamir-sync/src/version.rs:40–48`). Unsupported versions receive a typed error before database execution. Version 4 introduced typed options and strict unknown-field handling; older versions are rejected (`db_message.rs:32–39`; `version.rs:62–68`).
- The HTTP password-login transcript separately accepts protocol version 1 (`crates/net/shamir-connect/src/server/auth/http_login/transcript.rs:36–40`).

These are current supported versions, not a promise that the server supports current and previous versions across future releases. No general multi-version deprecation window is encoded in the release workflow.

### On-disk and interchange formats

The code has component-level markers, not one universal compatibility guarantee. The data-directory format epoch is a separate marker. Observed writers and readers:

| Format | Current observed behavior | Evidence |
|---|---|---|
| WAL entry | Writes magic `WAL2`, version 3; decoder accepts versions 1, 2 and 3; unknown versions fail. Body uses bincode. | `crates/storage/shamir-wal/src/entry/wal_entry_v2.rs:32–45,270–339` |
| WAL segment sidecar | Writes `WMT3`; valid `WMT2` is recognized as a legacy sealed segment, but lacks the pin state and requires replay. | `crates/storage/shamir-wal/src/entry/segment_meta.rs:52–65,117–145` |
| Data-directory epoch | `BASE_FORMAT_EPOCH = 1`, `CURRENT_FORMAT_EPOCH = 1`; migration module registry is empty. | `crates/server/shamir-sync/src/format_stamp/model/epochs.rs:1–8`; `.../format_stamp/migration/registry.rs:1–6` |
| Offline backup manifest | Offline writer emits format version 1; decoder accepts versions 1 and 2. Version 2 includes optional `format_epoch` fields. | Writer `crates/server/shamir-sync/src/sync/durability/backup/offline.rs:514–527,335–336`; decoder and v2 fields `.../backup/online/manifest.rs:115–128,137–147` |
| Online backup manifest | Writer emits format version 2 (`MANIFEST_FORMAT_VERSION_V2`); `build_v2` constructs an online manifest and the online backup protocol encodes and writes it. Decoder accepts versions 1 and 2. | `crates/server/shamir-sync/src/sync/durability/backup/online/manifest.rs:15–16,137–177`; writer path `.../backup/online/protocol.rs:877–896` |
| Replication seed | Exporter writes `format_version: 1`, `codec_version: 1`; verifier requires both to equal 1. | `crates/server/shamir-sync/src/sync/replication_seed/export/exporter.rs:359–360`; `.../verify/verifier.rs:39–52`; manifest fields `.../artifact/manifest.rs:8–24` |
| Logical dump | `DumpWriter::new` validates the header before writing; header validation requires format version 1. `DumpReader` checks framing version and validates the decoded header. | Writer `crates/server/shamir-sync/src/sync/replication_seed/artifact/logical_dump/stream/writer.rs:113–119`; header validator `.../artifact/logical_dump/header.rs:21–28`; reader `.../artifact/logical_dump/stream/reader.rs:27–40,94–96` |
| Vector-index snapshot | Current snapshot codec writes format version 2 and retains a legacy decode path. | `crates/index/shamir-vector/src/snapshot/codec.rs:37,509,543`; `.../snapshot/legacy.rs:17–32,67–95` |

`bincode` 1.3.3 is used for persisted WAL and other durable structures. The project’s `deny.toml` records the unmaintained advisory RUSTSEC-2025-0141, says 3.0.0 is a tombstone/no safe upgrade, and says migration affects durable formats (`deny.toml:55–67`). **PROPOSED, owner decision pending:** decide whether to keep the current codec with an exception or migrate durable uses through separately versioned formats; do not treat either option as settled here.

### Public APIs, query/OQL and configuration

Rust, TypeScript, Node/napi and WASM clients exist, but the release workflow does not define a public API compatibility window. The version-consistency check scans Cargo.toml files under its stated glob, including the Node crate's Cargo version (`crates/client/shamir-client-node/Cargo.toml:1–4`); it explicitly excludes only the Node native package's `package.json` version field. There is no npm publish step (`.github/workflows/release.yml:345–380`).

The query wire format has the explicit `query_version` mechanism above. This does not establish a general compatibility ledger for query builders or OQL. Configuration is strict in observed areas: unknown top-level config sections and invalid logging levels are rejected; batch request types deny unknown fields (`crates/server/shamir-server/src/boot/config.rs:520–525`; `crates/query/shamir-query-types/src/ops/batch/req/batch_limits.rs:32–34`). Do not assume that an older binary ignores a newer key.

### Upgrade and downgrade evidence

The release-1 plan requires a compatibility promise beginning at the first-release epoch (`docs/dev-artifacts/release-1/06-deferred-and-non-goals.md:62–75`). Current base/current epoch values are both 1, but the format migration registry is empty; those facts do not prove that every earlier catalog can be migrated. The operator guide documents the existing workflow: stop service, make a backup, run `format-migrate`, run `doctor`, then start only after success. It explicitly says pre-release data before the first stamped release requires logical export/import rather than in-place upgrade (`docs/guide-docs/guide/07-operations.md:2275–2323`). The changelog states that alpha-to-alpha in-place upgrade is not supported (`CHANGELOG.md:13`).

Rollback means restoring the verified pre-upgrade copy, not opening a modified newer-format data directory with an older binary (`docs/dev-artifacts/release-1/01-versioning-and-migrations.md:130–134`; deferred-work requirement `06-deferred-and-non-goals.md:67–75`). Replication seed is offline recovery into a new follower repository, explicitly not promotion or failover (`docs/guide-docs/guide/09-seed-recovery.md:5–15,30–42`).

## Proposed compatibility policy — owner decision pending

These are proposals, not current guarantees:

- **PROPOSED, owner decision pending — first compatibility boundary:** promise data compatibility from the first-release epoch only with an epoch fixture and CI open/migration check. The current epoch is 1 and migration registry is empty; do not extend the promise to arbitrary pre-release catalogs without evidence.
- **PROPOSED, owner decision pending — release stages:** keep `0.1.0-alpha.N` and any `0.1.0-rc.N` outside stable compatibility guarantees; start stable promises at `0.1.0`. Whether to publish RCs remains undecided.
- **PROPOSED, owner decision pending — protocol:** publish supported handshake/query-language versions for each release. A current-plus-previous query version policy is a possible default, only after compatibility tests and migration notes; no such window is promised today.
- **PROPOSED, owner decision pending — upgrade and downgrade:** keep forward-only migration as the default; downgrade by restoring a verified pre-upgrade copy. Do not promise rollback migration in place.
- **PROPOSED, owner decision pending — client APIs, query/OQL and config:** apply stable SemVer expectations and document breaking builder/OQL/config-key changes; choose the deprecation period and whether it is uniform across surfaces.
- **PROPOSED, owner decision pending — announcements:** use release-specific changelog entries and migration notes for breaking stable changes. No fixed release count or elapsed-time deprecation window is approved.
- **PROPOSED, owner decision pending — client distribution:** select which client packages and distribution channels are supported. The Node package is not published by the current release workflow.
- **PROPOSED, owner decision pending — bincode:** decide between retaining the dependency with a documented maintenance exception and migrating durable formats. Neither is adopted as policy here.
- **PROPOSED, owner decision pending — supported platforms and documentation language:** choose the promised runtime platform matrix and language policy; CI build targets do not settle runtime support.

Related documents: [first-release boundaries](./guide/first-release-boundaries.md), [hard-limit reference](./LIMITS_REFERENCE.md), [known limitations](./KNOWN_LIMITATIONS.md), [operator facts](./guide/operator-facts.md).
