# DB Body Codec: Named and Numeric Forms

This document specifies the two MessagePack body forms of the database
protocol — the string-keyed **named** form and the declaration-index-keyed
**numeric** form — for the bodies of `DbRequest` and `DbResponse` only.
Numeric is opt-in today; named is the default everywhere.

Related reading: `NUMERIC_WIRE_SEMANTICS.md` covers numeric **value**
semantics (integer widths, the `u64` promotion contract), not body shape;
this page is about body shape only. Variant id tables:
[wire-dictionary.json](wire-dictionary.json).

## 1. Scope

| Applies to | Does not apply to |
|---|---|
| The body of a `DbRequest` (either form) | Outer transport envelopes (frames around the body) |
| The body of a `DbResponse` (either form) | Handshake / authentication frames |
| The body of an `invalid_request` refusal reply | Subscription push envelopes |

Evidence: the request decode entry `decode_db_request` classifies and decodes
only a raw request body
(`crates/query/shamir-query-types/src/wire/preflight/request_decode.rs`); the
token-WebSocket **outer** envelope is always encoded with the named writer
regardless of the body codec — `encode_prereserved` uses
`rmp_serde::encode::write_named`, and the DB reply body travels inside the
envelope's `res` bytes field
(`crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs`,
`ErrorReply`/`SuccessReply`/`encode_prereserved`). The subscription push envelope likewise stays **outside the DbRequest/DbResponse
body selector**: the named outer envelope `PushEnvelope`
(`crates/net/shamir-connect/src/common/messages/push_envelope.rs:21-35`, with
`pub data: Option<Vec<u8>>` under `#[serde(with = "serde_bytes")]`, i.e. opaque
msgpack `bin` bytes) is encoded in `push.rs` with
`encode_reply(&envelope, BodyCodec::Named)` and its `data` field is set with
`data: Some(data)` (`crates/server/shamir-server/src/engine/subscriptions/flow/push.rs`,
`PushEnvelopeRef`/lines 151-158). The `data` field carries no
`DbRequest`/`DbResponse` body selector — the selector this page specifies
does not apply to it. Its producer may itself use a body codec: the payload
inside those bytes is produced by `make_event_data`/`make_keys_data`, which
take a `codec: BodyCodec` parameter and encode via `encode_reply(&payload, codec)`
(`crates/server/shamir-server/src/engine/subscriptions/core/payload.rs`). This
page makes no claim about which form that embedded payload takes — only that
the named outer `PushEnvelope` is outside the DbRequest/DbResponse body
selector and its `data` field is opaque bytes. Handshake /
authentication frames carry handshake-specific fields and no DB body codec
selector: the handshake schemas are `auth_init` (`user`, `client_nonce`,
`binding_mode`, `version`), `challenge` (`salt`, `kdf`, `memory_kb`, `time`,
`parallelism`, `argon2_version`, `server_nonce`), `client_proof` and
`auth_ok` (`server_signature`, `server_pub_key`, `identity_sig`,
`session_id`, `expires_at_ns`, optional resumption / rotation / KDF fields)
(`AUTH_PROTOCOL.md` §§2.1–2.4); the server-side views mirror exactly these
fields — `AuthInitView`, `ChallengeView` and `AuthOkView`
(`crates/net/shamir-connect/src/server/auth/handshake.rs:32-43,63-105`).
None of those opened frames or fields carries a DB body codec selector; this
observation is limited to the frames cited above. The selector this
page describes applies to the two DB bodies only; the request and response
outer envelopes and push envelopes cited above keep their separately named
encoding.

## 2. The two forms and the root grammar

| | Named form | Numeric form |
|---|---|---|
| Root of `DbRequest` | map with string keys, internally tagged by `"op"` | bare unsigned id (unit variant), one-entry map `{id: payload}` (payload variant) |
| Root of `DbResponse` | map with string keys, internally tagged by `"kind"` | same rules, own id table |
| Struct members | keyed by field name | keyed by declaration index (0-based) |
| Unit variant at a root | `{tag: name}` | bare unsigned id; a `{id: nil}` one-entry map is **decodable** for a unit variant but **never written** |

Evidence: named tagging — `wire-dictionary.json` `DbRequest.serde`
(`tag = "op"`, `rename_all = "snake_case"`) and `DbResponse`
(`tag = "kind"`); numeric grammar — module documentation and id-table
constants in
`crates/query/shamir-query-types/src/wire/preflight/numeric_caps.rs`
(`IdTable`, "declaration-position wire IDs … pinned by the `id_table_tests`
snapshot test against `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`")
and the root oracle
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/request_tests.rs`
(header: unit variants encode the bare id, payload variants the one-entry
map with the zero-based declaration index, `{id: nil}` decodable for unit
variants). The `{id: nil}` decodable-but-never-written rule is pinned by the
vector pair `dbrequest-ping` (`00`) and `dbrequest-ping-nil-form`
(`8100c0`) in
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
(both `accept`, variant `ping`).

### Variant ids

An id is the **zero-based declaration index** of the variant in the variant
list of the root type in `wire-dictionary.json` (`DbRequest.Ping` → 0,
`DbRequest.Status` → 21, `DbRequest.Execute` → 2). A client derives ids from
that file directly; the TypeScript generated tables mirror it and are drift-
checked against it: `generate-ids.ts` validates the parsed snapshot and
emits `{ wire name → { id, unit, rust } }`
(`crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generate-ids.ts`),
the committed tables live in
`crates/client/shamir-client-ts/src/core/support/wire-dict/ids/ids.gen.ts`,
and `ids/__tests__/ids-drift.test.ts` regenerates and asserts equality.

## 3. How the codec of a request is decided

The server **sniffs the body** — it reads only the root marker, the optional
map-length header, and the first-key marker; no value is decoded or
allocated:

- positive fixint (`0x00..=0x7f`) or uint8/16/32/64 (`0xcc..=0xcf`) at the
  root → numeric (bare unit id);
- fixmap/map16/map32 with a nonzero entry count → classify the first key:
  a string marker → named, an unsigned-integer marker → numeric;
- empty body, truncated map header, empty map, non-map non-unsigned root, or
  an unclassifiable first-key marker → the sniff refuses the body.

**Exactly one decoder runs. There is never a retry under the other codec.**
A body the sniff cannot classify is refused outright; it is never guessed as
named. Evidence: `sniff_root`, `BodyCodec`, `RootSniffError` and their
grammar documentation in
`crates/query/shamir-query-types/src/wire/preflight/root_sniff.rs`;
`decode_db_request` dispatches once on the sniff verdict with no fallback
(`request_decode.rs`); "no retry under another codec once a decision is
made" is also stated in the client's reply decoder
(`crates/client/shamir-client/src/client/api/codec.rs`).

## 4. Reply codec per transport

The reply body of a **normally returned** `DbResponse` is encoded under the
codec the request was decoded with
(`encode_reply`; named → `rmp_serde::to_vec_named`, numeric → the shared
numeric `wire_encode`; no fallback between codecs —
`crates/query/shamir-query-types/src/wire/preflight/reply_encode.rs`).

| Transport | Request decode point | Reply body codec | Outer envelope |
|---|---|---|---|
| Native session | `decode_db_request` in the native DB handler (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs`, `handle_with_request_id`) | the sniffed codec, carried through execution and used for every reply encode of that request | n/a (raw framed body) |
| Token WebSocket | `decode_db_request` in the token loop (`token_loop.rs`); the sniffed codec is forwarded into the scoped handler | the sniffed codec for the inner `res` bytes; refusal routes are named (§5) | always named |
| Bearer REST | `decode_db_request` in the REST executor (`crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs`) | the sniffed codec for a normally returned reply; the `decode_db_request` refusal itself is encoded in `err.reply_codec()` — numeric for numerically classified failures, named for unclassifiable/named failures — while pre-decode infrastructure/auth failures and post-decode classifier/handler denials are encoded named (§5) | HTTP body |

Evidence for the codec carry-through: `handle_decoded_with_request_id`
receives and reuses the `codec` parameter for its reply encodes, including
the stashed-serialized-response reuse keyed by codec
(`handler/core.rs`, final `encode_reply(&response, codec)`); REST forwards
`codec` through `ScopedHandler::handle`
(`executor.rs`, `NativeHandlerRid` trailing `BodyCodec` parameter).

A client **accepts a reply in either form regardless of the codec its
request used**: the client sniffs the reply body and runs exactly one
decoder, no fallback
(`crates/client/shamir-client/src/client/api/codec.rs`, `decode_db_response`).

## 5. Failure behaviour per transport

The **named path keeps its exact present error texts**; how much of that
text reaches the client depends on the transport. The decoder-level text is
transport-independent: on the named path the raw `rmp_serde` error text is
surfaced verbatim by `RequestDecodeError::Display` for the `NamedPreflight`/
`NamedDecode` arms (`request_decode.rs:62-64`); numeric-path
failures get their own new texts ("numeric body depth walk failed",
"numeric body failed cap validation", "numeric body failed strict decode",
`request_decode.rs:65-72`). Presentation per transport:

| Transport | Presentation of a refused request |
|---|---|
| Native session | the full decoder text: `DbResponse::Error` with `code: "invalid_request"` and `message: e.to_string()` — the raw decoder text verbatim (`handler/core.rs:568-573`) — encoded in `err.reply_codec()` (named for sniff/named-path failures, numeric for numeric-path failures, named for an unclassifiable body) |
| Token WebSocket | only the codec-neutral outer `invalid_request` envelope, carrying the optional `rid` and the string `invalid_request`; decoder diagnostics are **not** forwarded and the session is never touched (`token_loop.rs:349-363`); the envelope is always named (`encode_prereserved`). Post-decode `HandleDenial::Forbidden` denials go out as an inner named-encoded `DbResponse::Error` inside the named envelope (`denied_body(..., BodyCodec::Named)`); `HandleDenial::BadRequest` is the outer `invalid_request` envelope |
| Bearer REST | `DbResponse::Error` with `code == message == "invalid_request"` — the generic string exactly, no decoder text — HTTP status **400** (`ExecStatus::BadRequest` → `StatusCode::BAD_REQUEST`, `crates/net/shamir-transport-http/src/server/service.rs:409`), encoded in `err.reply_codec()` (named except for numeric-path decode failures) (`executor.rs:218-225,244-248`); pre-decode infrastructure and gate errors (`server_busy`, `unauthorized`, `rate_limited`, classifier denials) are always encoded **named**; if encoding the refusal itself fails, the fixed bytes `81 a4 6b 69 6e 64 a5 65 72 72 6f 72` (`{"kind":"error"}`) are sent instead |

Evidence: native — `handler/core.rs:564-573` (`decode_db_request` error
arm); REST — `executor.rs:244-249`, `Self::error` at `executor.rs:218-227`
(including the `unwrap_or_else` fallback bytes); token WebSocket —
`token_loop.rs:349-365` (`decode_db_request` error arm; comment: "A refused
body … is answered by the codec-neutral outer `invalid_request` envelope
and never touches the session"). Errors are never retried under the other
codec (§3).

## 6. Limits on request bodies today

| Limit | Applies to | Rule |
|---|---|---|
| Raw depth walker | **numeric request bodies only** | every container is bounded by `MAX_RAW_WIRE_DEPTH = 256` from the body root; deeper nesting is refused (`messagepack container nesting exceeds raw wire depth bound`) |
| Alias caps (1000 entries) | **both named and numeric request bodies**, each via its own preflight | `BatchRequest` field collections — numeric fields 7 (`queries`), 11 (`interner_epochs`) and 9 (`return_only`) — allow at most `BatchLimits::CEILING.max_queries` = 1000 occurrences per collection; on the numeric path the 1001st occurrence is refused before its value is read (`… exceeds the 1000-entry alias cap`) and the count resets per collection and per nested batch |

The **named path also enforces the same 1000-entry alias caps**, through its
own raw named preflight (`validate_request_alias_caps`, wired into
`decode_db_request`'s named arm as `NamedPreflight`); evidence:
`crates/query/shamir-query-types/src/ops/batch/req/options/wire_preflight.rs`
and `crates/query/shamir-query-types/src/ops/batch/req/options/decode_caps.rs`
("Untrusted request bytes MUST pass `validate_request_alias_caps` first").

**The named path has no raw depth walker.** The named decode arm runs only
named alias-cap validation and `rmp_serde::from_slice`; whether a physical depth
bound should also exist on the named path is an **open decision**, not a
feature of this protocol version. Evidence: `decode_db_request` named arm
versus numeric arm
(`request_decode.rs`: named = `validate_request_alias_caps` +
`from_slice`; numeric = `walk_raw_body` + `validate_numeric_request_caps` +
`wire_decode`); `MAX_RAW_WIRE_DEPTH` in
`crates/query/shamir-query-types/src/wire/preflight/raw_cursor.rs`;
`MAX_ALIAS_ENTRIES = BatchLimits::CEILING.max_queries`, the 1001st-
occurrence rule, per-collection/per-batch reset, and composition (alias
walk first, then whole-body raw-depth pass) in
`crates/query/shamir-query-types/src/wire/preflight/numeric_caps.rs`;
`BatchLimits::CEILING { max_queries: 1000 }` in
`crates/query/shamir-query-types/src/ops/batch/req/batch_limits.rs`.

## 7. The `x-shamir-body-codec` header

- Name: `x-shamir-body-codec` (`BODY_CODEC_HEADER`,
  `crates/query/shamir-query-types/src/wire/preflight/reply_encode.rs`).
- Grammar (`parse_body_codec_header`, same file): no value → absent
  (`None`); exactly one value which, after trimming ASCII whitespace and
  ASCII-case-insensitively, equals `named` or `numeric` → that codec; any
  other single value → `invalid body codec`; two or more values →
  `duplicate body codec header`, regardless of content.
- Who sends it today: the Rust client, on the REST path only, for a numeric
  request — `x-shamir-body-codec: numeric`; a named request sends **no**
  such header and the HTTP request stays byte-identical to the pre-codec
  client
  (`crates/client/shamir-client/src/client/transport/token/http_conn.rs`,
  `post_request`; `crates/client/shamir-client/src/client/session/token/options.rs`).
- The **server does not read this header yet**. No server code calls
  `parse_body_codec_header`; its own documentation states "Nothing reads
  the header yet: it is wired into request handling in a later round"
  (`reply_encode.rs`). The body decides which decoder runs (§3), not the
  header.

## 8. Rollout state

- **Named is the default everywhere.** The Rust client defaults to
  `BodyCodec::Named`
  (`crates/client/shamir-client/src/client/session/client.rs`) and switches
  only via the explicit `connect_with_body_codec` /
  `connect_ws_with_body_codec` / `connect_plain_with_body_codec` options
  (`crates/client/shamir-client/src/client/session/entry.rs`,
  `ConnectOptions::with_body_codec` in
  `crates/client/shamir-client/src/client/session/options.rs`).
- **The server accepts both forms** at all its request decode points
  (§4) — the sniff decides per body.
- **TypeScript codec support today** (`crates/client/shamir-client-ts/src/core/support/wire-dict/root/`):
  - unit variants of **both** roots, encoded as the bare id and decoded
    from the bare id or the `{id: nil}` form (`root/common.ts`,
    `encodeRootValue`/`decodeRootValue`, `RootVariantEntry.unit`);
  - exactly one payload variant: `DbResponse::TxRolledBack`, whose struct
    payload is field index 0, `tx_handle: u64` (`root/response.ts`,
    `TX_ROLLED_BACK_FIELDS`);
  - **no** `DbRequest` payload variant: `root/request.ts` passes empty
    payload encoder/reader tables, and any payload variant of either root
    raises `UnsupportedRootVariantError`
    (`root/common.ts`, `errors.ts`).

This slice is **not** full TypeScript coverage of the type graph; see §10.

## 9. Worked examples (exact bytes)

Bytes are copied verbatim from the shared numeric vector file
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
(family `root`) and from the root oracle
`crates/query/shamir-query-types/src/wire/codec/tests/derive/typed_error_contract.rs`
as exercised against both roots by
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/typed_error_tests.rs`.
Unit-variant root bytes are additionally pinned by the root oracles. The
request oracle's `samples()` table declares `("Ping", 0, DbRequest::Ping)` at
`request_tests.rs:128`, and its numeric mismatch guard pushes a failure for
every unit variant unless `numeric == [id]`
(`request_tests.rs:388-394`, "expected bare id {id:#04x}") — for `Ping`
(id 0) that literal is `[0x00]`, matching the exact hex `00` of the shared
vector `dbrequest-ping`. The response oracle does the same:
`samples()` declares `("Pong", 0, DbResponse::Pong)` at
`response_tests.rs:156`, and the unit guard at `response_tests.rs:434-440`
fixes `DbResponse::Pong` at exactly `00`.
Hex is as written in the files.

| Bytes (hex) | Vector / oracle case | Meaning |
|---|---|---|
| `00` | `dbrequest-ping` / `dbresponse-pong`, accept — the shared vector's exact hex `00`; request oracle `request_tests.rs:128,388-394` (`Ping` = id 0, unit → `numeric == [id]` = `[0x00]`), response oracle `response_tests.rs:156,434-440` (`Pong` = id 0, same `[0x00]` pin) | bare unit id: `DbRequest::Ping` (id 0), `DbResponse::Pong` (id 0) |
| `8100c0` | `dbrequest-ping-nil-form`, accept | the `{id: nil}` map form of a unit variant — decodable, never written by a producer |
| `8112810009` | `dbresponse-tx-rolled-back`, accept | one-entry map `{id 0x12 = 18: payload}`; the payload is an indexed struct map `{field 0: 9}` (field index 0 = `tx_handle`, value fixint 9) |
| `810283000401a3646230028600c002c20783a17282008100830092a3686f74a57573657273018200910001c2058100820005010a01c3a169820081018200a57573657273019181a37174790101c3a177830081008200a57573657273018200910001c201c3038109810091a661637469766508c20a8a0032010a021e03ce00a00000040405cd03e806cd271007ce000f424008ce000186a009ce000f42400c00` | `dbrequest-execute-frame-a`, accept | payload variant at root: one-entry map, id `02` (`Execute`), payload an indexed struct map (filter, parameters, resource refs) |
| `8163c0` | `dbrequest-reject-unknown-identifier` / `dbresponse-reject-unknown-identifier`, reject, error class `invalid-identifier`; oracle `CASES[0]` (`81 63 c0`, `InvalidIdentifier`) | one-entry map with key `0x63` = 99, an id no variant owns |
| `8200c001c0` | `dbrequest-reject-second-entry`, reject, error class `multiple-entries`; oracle `CASES[1]` (`82 00 c0 01 c0`, `MultipleEntries`) | two entries in the external-enum root map — a second root entry is refused |
| `80` | `dbrequest-reject-empty-map`, reject, error class `invalid-shape` | empty root map has no first key (the sniff refuses it as `EmptyMap`) |
| `a178` | `dbrequest-reject-root-string`, reject, error class `invalid-shape` | a string root is neither map nor unsigned integer (`NotMapOrUnsigned`) |

The error classes `invalid-identifier`, `invalid-shape`, `multiple-entries`
and `decode` are the four classes covered by the shared typed-error contract
(`typed_error_contract.rs`, the `Expected` enum's four variants and the
`CASES` table) — they are not the whole of `StrictIdsError`, which also has a
`PositionalStruct` variant (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:10-26`).

## 10. Not covered yet

Explicitly **not** in scope today; no dates or versions are promised:

- TypeScript codec coverage of the two roots is a **slice**, not the full
  root payload type graph: the dedicated root codec covers only the unit
  variants of both roots and `DbResponse::TxRolledBack` (§8), while the TS
  network paths still call the generic named `encode`/`decode`
  (`crates/client/shamir-client-ts/src/core/protocol/token/{http.ts,ws.ts}`
  importing `crates/client/shamir-client-ts/src/core/protocol/framing.ts`).
  Full TypeScript type-graph support remains future/unimplemented. This is
  unimplemented TS coverage — it says nothing about the Rust numeric
  grammar, which is implemented (§2, §9).
- Generic `QueryValue` maps remain **data**, not protocol dictionary maps:
  `IndexedMap` forwards dynamic map keys unchanged
  (`crates/query/shamir-query-types/src/wire/codec/indexed_keys.rs:58-79`),
  and `QueryValue` maps use string keys. A numeric root/DTO does not turn
  dynamic value-map keys into indexed protocol identifiers. DTO conversion
  for the current step-7 named reply DTOs/projections remains pending where
  the ledger lists them
  (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt`:
  the listed reply DTOs are `Pending` in the inventory design).
- Out-of-codec selection concerns, not numeric-grammar gaps: no decision has
  been made on a named-path depth bound (§6), and the server does not read
  the `x-shamir-body-codec` header (§7); both are codec-selection choices
  kept open in §§6–7, not missing numeric forms.
- Whether the named form is eventually removed is a separate, later owner
  decision; nothing here changes the named form's behaviour.
