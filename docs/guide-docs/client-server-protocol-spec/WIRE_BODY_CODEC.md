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
(`encode_prereserved` uses `rmp_serde::encode::write_named`);
the DB reply body travels inside the envelope's `res` bytes field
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
`crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/ids.gen.ts`,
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
`crates/query/shamir-query-types/src/wire/preflight/reply/encode.rs`).

| Transport | Request decode point | Reply body codec | Outer envelope |
|---|---|---|---|
| Native session | `decode_db_request` in the native DB handler (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs`, `handle_with_request_id`) | the sniffed codec, carried through execution and used for every reply encode of that request | always a **named** msgpack envelope; the body codec applies only to the inner opaque bytes — the server reads the inner request bytes from `RequestEnvelopeView.req` (`envelope.rs:121-132,134-152`) and returns the inner `DbResponse` bytes in `ResponseEnvelope.res` (`envelope.rs:154-179`); envelopes are written/decoded with `rmp_serde::to_vec_named`/`from_slice` (`envelope.rs:49-57,171-179`) |
| Token WebSocket | `decode_db_request` in the token loop (`token_loop.rs`); the sniffed codec is forwarded into the scoped handler | the sniffed codec for the inner `res` bytes; refusal routes are named (§5) | always named |
| Bearer REST | `decode_db_request` in the REST executor (`crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs`) | the sniffed codec for a normally returned reply; the `decode_db_request` refusal is encoded in the codec `err.reply_codec()` selects — numeric for numerically classified failures, named for sniff/named failures — and if that encode ever failed the executor substitutes fixed bytes (§5); other error routes are not specified here (§5) | HTTP body |

Evidence for the codec carry-through: `handle_decoded_with_request_id`
receives and reuses the `codec` parameter for its reply encodes, including
the stashed-serialized-response reuse keyed by codec
(`handler/core.rs`, final `encode_reply(&response, codec)`); REST forwards
`codec` through `ScopedHandler::handle`
(`executor.rs`, `NativeHandlerRid` trailing `BodyCodec` parameter).
Native plumbing: the frame is decoded into a `RequestEnvelopeView` in the
request loop (`request_loop.rs:347`), the borrowed-path dispatcher
`dispatch_request_view` runs the session-validity and rate gates
(`dispatch.rs:181-222`, gates at 194-211), the handler receives the borrowed
`view.req` bytes (`dispatch.rs:215-217`), and the inner reply bytes are
wrapped by `ResponseEnvelope::ok` (`dispatch.rs:219-222`), all envelopes
encoded named (`request_loop.rs:373,387,403,412`; `dispatch.rs:219-222`).

The **Rust client** accepts a reply in either form regardless of the codec its
request used: the client sniffs the reply body and runs exactly one
decoder, no fallback
(`crates/client/shamir-client/src/client/api/codec.rs:25-53`,
`decode_db_response`). The TypeScript network paths are not covered by this
claim: they still call the generic named `encode`/`decode`
(§10, §8 — `crates/client/shamir-client-ts/src/core/protocol/token/{http.ts,ws.ts}`
importing `framing.ts`).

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
| Token WebSocket | only the codec-neutral outer `invalid_request` envelope, carrying the optional `rid` and the string `invalid_request`; decoder diagnostics are **not** forwarded (`token_loop.rs:349-363`). This refusal point is reached only **after** the post-auth rate-limit gate has checked and debited the session bucket (`token_loop.rs:341-348`; `crates/net/shamir-connect/src/server/state/session.rs:405-448` — check plus atomic debit); what the refusal skips is the later work — the activity timestamp update `session.touch_at(now)` and the scoped handler are reached only after decode succeeds (`token_loop.rs:365-378,379-389`). The envelope is always named (`encode_prereserved`). Post-decode `HandleDenial::Forbidden` denials go out as an inner named-encoded `DbResponse::Error` inside the named envelope (`denied_body(..., BodyCodec::Named)`); `HandleDenial::BadRequest` is the outer `invalid_request` envelope |
| Bearer REST | `DbResponse::Error` with `code == message == "invalid_request"` — the generic string exactly, no decoder text — HTTP status **400** (`ExecStatus::BadRequest` → `StatusCode::BAD_REQUEST`, `exec_status` at `crates/net/shamir-transport-http/src/server/service.rs:406-414`, BadRequest at 409), encoded in `err.reply_codec()` — numeric for numerically classified failures, named for sniff/named failures — (`executor.rs:244-248`; `Self::error` at `executor.rs:218-232`, including the `unwrap_or_else` fallback bytes `81 a4 6b 69 6e 64 a5 65 72 72 6f 72` = `{"kind":"error"}`)

Other REST executor and HTTP-gate outcomes are outside the decode-refusal behavior specified here.

Evidence: native — `handler/core.rs:564-573` (`decode_db_request` error
arm); REST decode refusals — `executor.rs:244-248` with HTTP 400 via
`service.rs:406-414` (BadRequest arm at 409), the executor-level `BadRequest` outcome and the numeric reply bytes of a
numeric-classified refusal (an unknown numeric id) are pinned by
`codec_dispatch_tests.rs`; REST post-decode and HTTP-gate responses are
**outside** the decode-refusal statement above and are not further specified
here. Errors are never retried under
the other codec (§3).

**ASCII-text bodies sniff as numeric.** Because every byte `0x00..=0x7f` is a
positive fixint (`root_sniff.rs:55-56`, dispatch at `root_sniff.rs:74,112`),
a raw body starting with ASCII text such as `shk1-…` — first byte `s` =
`0x73` — is *classified* `BodyCodec::Numeric` by the sniff. The refusal,
however, never reaches strict numeric decode: inside
`decode_db_request`'s numeric arm the raw depth walker `walk_raw_body` runs
**before** `wire_decode` (`request_decode.rs:100-103`), and it consumes the
leading `s` byte as a positive fixint scalar, then rejects the remaining
bytes as trailing data (`RawCursorError::Malformed`,
`raw_cursor.rs:418-424` — `skip_value` followed by the
`cursor.pos != body.len()` trailing check). The failure surfaces as
`RequestDecodeError::NumericDepth` (`request_decode.rs:35,101`), and
`reply_codec()` still answers `BodyCodec::Numeric` for that arm
(`request_decode.rs:50-52`). On the native and REST paths the refusal is
therefore a **numeric** `invalid_request` body (REST: HTTP 400 through the transport status mapping). The ASCII-text example
itself is derived from the source path above; the REST executor test
`crates/server/shamir-server-security/src/security/perimeter/http_rest/tests/codec_dispatch_tests.rs`
pins the numeric reply for a different numeric-classified refusal (an unknown
numeric id), not for this ASCII body.
In short: numeric *classification*, but a **raw-preflight** refusal
(`NumericDepth`) — not a strict numeric decode or any
"unowned identifier" judgement; the body is never strictly decoded.

**The bodyless selector and payload codec are distinct:** a complete body determines its own codec; for a bodyless HTTP request only, the request selector chooses the synthesized reply codec. The alias-cap preflight belongs to request ingress; it is not the owner of trailing-byte policy for replication payloads or persisted records.
## 6. Limits on request bodies

| Limit | Applies to | Rule |
|---|---|---|
| Raw depth walker | **named and numeric request bodies** | every container is bounded by `MAX_RAW_WIRE_DEPTH = 256` from the body root; deeper nesting is refused (`messagepack container nesting exceeds raw wire depth bound (256)`) |
| Alias caps (1000 entries) | **both named and numeric request bodies**, each via its own preflight | `BatchRequest` field collections — numeric fields 7 (`queries`), 11 (`interner_epochs`) and 9 (`return_only`) — allow at most `BatchLimits::CEILING.max_queries` = 1000 occurrences per collection; on the numeric path the **alias walker** refuses at the 1001st occurrence before reading that entry's value (`… exceeds the 1000-entry alias cap`) — note this early stop is within the alias walk only; the earlier whole-body structural pass has already scanned the full body (below) — and the count resets per collection and per nested batch |

Both paths run the raw-depth walk before recursive decoding. The named path then runs `validate_request_alias_caps`; the numeric path runs its schema-aware alias-cap walk before `wire_decode` (`request_decode.rs:100-129`). On named requests, an over-depth result takes precedence over alias-preflight errors; otherwise the raw walk's result is returned after alias validation (`request_decode.rs:106-119`).

On the numeric path the whole-body raw walk runs first, before the alias-cap pass. The alias walker refuses at the 1001st collection entry before reading that entry's value (`numeric_caps.rs:382-385,550-570`; `request_decode.rs:121-129`). The walk therefore stops the alias traversal there, but not before the preceding raw-depth pass has structurally scanned the body.

**Both request codecs enforce the same raw physical depth bound.** The
named decode arm first runs `walk_raw_body` and refuses over-depth input
before its alias-cap validation and `rmp_serde::from_slice`; the numeric
arm runs the same structural walk before schema-aware alias caps and
`wire_decode` (`request_decode.rs:103-129`). The named entrance's raw walk
preserves its alias-cap diagnostic precedence for malformed or under-cap
bodies, while an observed over-depth prefix is refused before recursive
validation. `MAX_RAW_WIRE_DEPTH = 256` counts containers from the inner body
root (scalar = 0, root container = 1); transport byte limits and semantic
filter/batch depth limits remain separate.

## 7. The `x-shamir-body-codec` header

- Name: `x-shamir-body-codec` (`BODY_CODEC_HEADER`,
  `crates/query/shamir-query-types/src/wire/preflight/reply/encode.rs`).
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
  (`reply/encode.rs`). The body decides which decoder runs (§3), not the
  header.

## 8. Rollout state

- **Named is the default everywhere.** The Rust client defaults to
  `BodyCodec::Named`
  (`crates/client/shamir-client/src/client/session/client.rs`) and switches
  only via the explicit `connect_with_body_codec` /
  `connect_ws_with_body_codec` / `connect_plain_with_body_codec` entry
  points, each taking a `BodyCodecOptions` built with
  `ConnectOptions::with_body_codec` (which returns `BodyCodecOptions`)
  (`crates/client/shamir-client/src/client/session/entry.rs:81-98`,
  `crates/client/shamir-client/src/client/session/options.rs:65-77`). The
  REST client selects the codec via `TokenHttpOptions::with_body_codec`
  (`crates/client/shamir-client/src/client/session/token/options.rs:24-49`);
  The Rust token WebSocket client also supports
  `TokenWsOptions::with_body_codec(BodyCodec)`; `Named` remains the default
  (`crates/client/shamir-client/src/client/session/token/options.rs:59-112`).
- **The server accepts both forms** at all its request decode points
  (§4) — the sniff decides per body.
- **TypeScript codec support today** (`crates/client/shamir-client-ts/src/core/support/wire-dict/root/`):
  - unit variants of **both** roots, encoded as the bare id and decoded
    from the bare id or the `{id: nil}` form (`root/common.ts`,
    `encodeRootValue`/`decodeRootValue`, `RootVariantEntry.unit`);
  - payload variants whose generated field tables exist in `ids.gen.ts`
    (`DB_REQUEST_PAYLOAD_FIELDS`, `ids.gen.ts:73-110`; `DB_RESPONSE_PAYLOAD_FIELDS`,
    `ids.gen.ts:111-160`): `DbRequest` — `tx_rollback`,
    `change_password_challenge`, `set_superuser`, `set_replicator`,
    `list_api_tokens`, `revoke_api_token`, `revoke_user_tokens`,
    `get_ddl_op_status`; `DbResponse` — `as_of_visibility_timeout`,
    `user_created`, `superuser_set`, `replicator_set`,
    `api_user_tokens_revoked`, `error`, `tx_opened`, `tx_rolled_back`,
    `change_password_challenge` (payload encoders/decoders are built from
    these tables in `root/request.ts:12-15` and `root/response.ts:9-12`,
    exercised by `root/__tests__/root.test.ts:39-52,100-161`).
  - payload variants **outside** those tables (e.g. `DbRequest::execute`,
    `wait_for_visibility`, `DbResponse::batch`) raise
    `UnsupportedRootVariantError` on encode of a well-formed frame, and a
    well-formed frame at such a site raises it on decode
    (`root/common.ts:286-292,303-323`; `root.test.ts:163-197`). Nuance: an
    **unsupported malformed payload can fail the strict parse first** — for
    the frames of the cited tests, a second root entry after a well-formed
    first payload is `multiple-entries` (a truncated second key is `decode`:
    the reader parses the first payload and the second key before raising it),
    a positional array payload is `positional-struct`, trailing bytes are
    `decode` (`root.test.ts:199-247`); `UnsupportedRootVariantError` is never reached
    for such frames.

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
| `810283000401a3646230028600c002c20783a17282008100830092a3686f74a57573657273018200910001c2058100820005010a01c3a169820081018200a57573657273019181a37174790101c3a177830081008200a57573657273018200910001c201c3038109810091a661637469766508c20a8a0032010a021e03ce00a00000040405cd03e806cd271007ce000f424008ce000186a009ce000f42400c00` | `dbrequest-execute-frame-a`, accept | payload variant at root: one-entry map, id `02` (`Execute`), payload the indexed `Execute` struct map — fields 0 `query_version` (fixint 4), 1 `db` (`"db0"`), 2 `batch` (`BatchRequest`); see the exact vector and `execute_oracle_tests.rs:10-14,188-194,485-500` |
| `8163c0` | `dbrequest-reject-unknown-identifier` / `dbresponse-reject-unknown-identifier`, reject, error class `invalid-identifier`; oracle `CASES[0]` (`81 63 c0`, `InvalidIdentifier`) | one-entry map with key `0x63` = 99, an id no variant owns |
| `8200c001c0` | `dbrequest-reject-second-entry`, reject, error class `multiple-entries`; oracle `CASES[1]` (`82 00 c0 01 c0`, `MultipleEntries`) | two entries in the external-enum root map — a second root entry is refused. **Class depends on the observer**: `MultipleEntries` is the typed strict-decode oracle result (`typed_error_contract.rs:10-15`), but the server ingress preflight intercepts a second root entry earlier, in the numeric caps walker, reporting `NumericCaps(Malformed)` (`preflight/tests/request_decode_tests.rs:621-628`) |
| `80` | `dbrequest-reject-empty-map`, reject, error class `invalid-shape` | empty root map has no first key (the sniff refuses it as `EmptyMap`) |
| `a178` | `dbrequest-reject-root-string`, reject, error class `invalid-shape` | a string root is neither map nor unsigned integer (`NotMapOrUnsigned`) |

The error classes `invalid-identifier`, `invalid-shape`, `multiple-entries`
and `decode` are the four classes covered by the shared typed-error contract
(`typed_error_contract.rs`, the `Expected` enum's four variants and the
`CASES` table) — they are not the whole of `StrictIdsError`, which also has a
`PositionalStruct` variant (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:10-26`).
The error classes in this table and in `CASES` label the **strict-codec /
typed-oracle** layer; they are not the server's ingress classification, which
(`decode_db_request`) reports per `RequestDecodeError` arm — e.g. the
`multiple-entries` oracle case surfaces at ingress as `NumericCaps(Malformed)`
(above), and the numeric alias caps add the `… exceeds the 1000-entry alias
cap` class of §6.

## 10. Not covered yet

Explicitly **not** in scope today; no dates or versions are promised:

- TypeScript codec coverage of the two roots is a **slice**, not the full
  root payload type graph: the dedicated root codec covers the unit variants
of both roots and the payload variants listed in §8, while the TS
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
  dynamic value-map keys into indexed protocol identifiers. The specific
  step-7 reply-projection DTO conversions listed in the ledger remain
  pending rather than converted. The pending shard
  `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt`
  currently lists **10** types (`step_7.txt:1-10`); six other step-7 leaves
  are recorded **Classified** through standalone byte-oracle drift proofs
  (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/status.rs:18-50,120-148`).
  The typed reply boundary is a necessary design item because a generic
  adapter preserves dynamic map keys rather than indexing them
  (`docs/dev-artifacts/design/wire-dict-2-step-7-reply-dtos.md:132`), and the
  per-family plan rows keep the listed migrations **Pending** (e.g. the
  SeedRepositoryStatus and Migration-six rows,
  `wire-dict-2-step-7-reply-dtos.md:128,130`, with the pending shard at
  `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt`).
  This is a statement about those listed DTO conversions only — not a claim
  that all replies, or all `DbResponse` types, are non-numeric.
- Out-of-codec selection concerns, not numeric-grammar gaps: no decision has
  been made on a named-path depth bound (§6), and the server does not read
  the `x-shamir-body-codec` header (§7); both are codec-selection choices
  kept open in §§6–7, not missing numeric forms.
- Whether the named form is eventually removed is a separate, later owner
  decision; nothing here changes the named form's behaviour.

## 11. The three independent subscription roots (registered; emission off)

The fixed root set of the dictionary is now FIVE: the two DB roots plus the
numeric subscription path's independent roots (report 451 §2):

- `SubscriptionPush` — the outer push struct
  `{0 kind, 1 sub, 2 seq, 3? data:bin, 4? gap_at}` with `PushKind`
  Event 0 / Gap 1 / SlowConsumer 2 / Ready 3 / Closed 4 (declaration
  order). `data` rides a bins-only adapter; optional members mean absent,
  never nil.
- `SubscriptionData` — the inner union inside that bin:
  `{0 Records, 1 Keys, 2 ReactiveSuccess (bare BatchResponse),
  3 ReactiveError}`.
- `SubscriptionResultValue` — the grant union at `results[alias].value`:
  `{9: SubscribeGrant}` / `{10: UnsubscribeGrant}` — tags 9/10 deliberately
  skip the record-only hole 0..=8; `QueryResult.value` itself stays
  `Option<QueryValue>`, so the grant interior is reachable only through the
  typed slot reader at the executed alias, never as a graph edge.

Full member tables, refusals and the shared byte corpus are in
`SUBSCRIPTIONS.md` §15. These roots are registered readers only: no numeric
subscription emission is enabled, and the named grant/push forms of
`SUBSCRIPTIONS.md` §§6–9 are unchanged.
