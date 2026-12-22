# Transport: HTTPS REST (Numeric-Only)

Status: implemented for 0.1.0 in the crate `crates/net/shamir-transport-http`.
This transport serves exactly two fixed HTTP/1.1 routes over TLS 1.3 and is
**transport-only**: session verification and operation dispatch are injected
via the `RestSessionVerifier` and `RestDispatcher` traits, wired by the server.

**Not available in the server yet:** nothing issues request nonces or
REST-audience sessions, so a server with `security.rest_listener.enabled: true`
refuses to start with a configuration error. The acquisition steps below describe
the target contract.

## 1. Scope

| Route | Method | Auth | Result |
|---|---|---|---|
| `/shamir/v1/ping` | `GET` | none | `200 OK`, empty body |
| `/shamir/v1/request` | `POST` | session handle + proof + one-use nonce | `200 OK`, numeric msgpack reply |

- There is **no HTTP login**, no password login, no bearer token, no cookie,
  no credential-administration route, and no other route of any kind.
- REST-only sessions are acquired **out-of-band** over a WS/native control
  connection, for one explicitly configured authoritative HTTPS authority.
- The REST audience is `rest:<authority>` (see §8). A stream-audience handle
  cannot be used on REST and vice versa.
- The `POST /shamir/v1/request` body is **unchanged numeric wire bytes**
  (msgpack); the transport never decodes DB bodies. Transactions, cursors,
  subscriptions, replication and credential administration are denied over
  REST with `403` (see §7) and are never dispatched.

## 2. TLS-Only Listener

`tls13_http_config(base)` builds, from the base `rustls::ServerConfig`
(reusing its crypto provider and certificate resolver):

- TLS **1.3 only** (`with_protocol_versions(&[TLS13])`),
- ALPN `http/1.1` only,
- `max_early_data_size = 0` (**no 0-RTT**).

`serve` always applies this config; there is no plain-HTTP mode. Plaintext
bytes sent to the port fail the TLS handshake and receive **no HTTP
response**.

One request per TLS connection: every response carries `Connection: close`.
No keep-alive, pipelining, HTTP/2, redirects, or compression. After writing
the response the server shuts down its write side and lingers at most
**500 ms** discarding up to **64 KiB** of still-inbound bytes, then closes
(so a still-uploading client can receive the response). On shutdown, in-flight
connections are drained up to `connection_drain_timeout`, then aborted.

## 3. Limits and Defaults (`RestLimits`)

| Limit | Default | Effect when exceeded |
|---|---|---|
| `max_head_bytes` | 8192 | `431` |
| `max_headers` | 64 | `431` |
| `max_body_bytes` | 16777216 (16 MiB) | `413`, before the body is read |
| `tls_handshake_timeout` | 5 s | connection closed silently |
| `head_timeout` | 5 s | `408` |
| `body_timeout` | 30 s | `408` |
| `write_timeout` | 30 s | — |
| `connection_drain_timeout` | 5 s | — |

The head is read **byte-bounded** (the limit is enforced per buffered byte,
with CRLF transition checks inline). The body is read to **exactly** the
declared `Content-Length`; the buffer grows only as bytes arrive, so a
declared size cannot pre-allocate. Bytes read past the head end (`leftover`)
are consumed first as body bytes.

`RestServerConfig::new(authority)` derives the audience from the authority
and fails with `RestConfigError::InvalidAuthority` for a non-canonical
authority; `with_limits` overrides the limits.

## 4. Route Resolution

`resolve_route(method, target)` over the fixed table:

- Target not starting with `/`, containing `?`, `#`, `%`, or any byte outside
  `0x21..=0x7e` → `400` (malformed target).
- Known path, wrong method → `405` with `Allow: GET` (ping) or `Allow: POST`
  (request).
- Unknown path → `404`.

`GET /shamir/v1/ping` additionally requires a single non-empty `Host` header
and rejects a declared non-zero `Content-Length` or any `Expect` header with
`400`; it does not read a body.

## 5. Request-Head Framing (`framing/head.rs`)

- HTTP/1.1 only; request line is exactly three single-space-separated tokens
  `METHOD SP target SP HTTP/1.1`; method is a non-empty RFC 7230 `tchar`
  token; target is non-empty printable ASCII; no tabs anywhere in the line.
- **CRLF line endings only.** A bare LF or a CR not followed by LF is
  malformed (checked both incrementally while reading and at parse time).
- No obs-fold: a header line starting with SP/TAB is malformed.
- Header names are `tchar`, lowercased for lookup; values are OWS-trimmed;
  control bytes `< 0x20` (except HTAB) and `0x7f` in a value are malformed.
- The head must end with `\r\n\r\n`; a closed stream before that is
  incomplete.
- `Host` must appear **exactly once** and be non-empty. Its value is **not**
  used as the proof authority — the configured canonical authority is always
  bound. Forwarded headers (`X-Forwarded-*` and similar) are ignored.
- `Transfer-Encoding` is rejected outright: fixed `Content-Length` only.
- Singleton headers, duplicated → malformed (`400`): `host`,
  `content-length`, `content-type`, `authorization`, `x-shamir-rest-nonce`,
  `x-shamir-proof`, `x-shamir-request-id`, `content-encoding`, `expect`.
- `Content-Length` is OWS-trimmed, then must be non-empty ASCII digits
  fitting `u64` (no signs, no internal whitespace; overflow is malformed).

Body framing (`framing/body.rs`): exactly the declared byte count is read
from the stream after the head; a short stream → `400`; deadline exceeded →
`408`. Bytes beyond `Content-Length` are **not** part of the request; the
connection is closed after the response.

## 6. `POST /shamir/v1/request` Header Contract

Checked in order; failures are generic (no error bodies).

| Header | Requirement | Failure |
|---|---|---|
| `Content-Length` | required | missing → `411` |
| `Content-Length` | declared value `<= max_body_bytes` | `413` before the body is read |
| `Content-Type` | required, UTF-8, exactly `application/msgpack` | else `415` |
| `Content-Encoding` | must be absent | `415` |
| `Expect` | must be absent | `400` |
| `Authorization` | `ShamirSession <handle>` | missing → `401`; malformed → `400` |
| `X-Shamir-Rest-Nonce` | unpadded base64url of 32 bytes | missing → `401`; malformed → `400` |
| `X-Shamir-Proof` | unpadded base64url of `kind ‖ proof` | missing → `401`; malformed → `400` |
| `X-Shamir-Request-Id` | canonical decimal `u32` | missing → `401`; malformed → `400` |

Canonical encodings are strict and re-encoded round-trip checked:

- `<handle>` is the canonical wire string `ss1.` + unpadded base64url of the
  32-byte handle (wrong prefix, padding, whitespace, wrong length, or
  non-canonical trailing bits rejected; extra spaces rejected).
- The nonce is unpadded base64url of exactly 32 bytes (server-generated
  nonces are non-zero).
- The proof is unpadded base64url of `kind_byte ‖ proof bytes`, where kind
  `1` = Ed25519 signature (64 bytes), kind `2` = HMAC-SHA256 tag (32 bytes);
  unknown kind, wrong length, or trailing bytes rejected.
- The request id is canonical decimal: no leading zeros (a lone `0` is fine),
  ASCII digits only, fits `u32`.

A duplicate security header is caught at head-parse time (§5) → `400`
before any verification. None of these checks apply to `ping`.

## 7. Verification and Dispatch

After framing and header checks the transport builds a
`RestRequestPresentation`:

```text
handle            decoded SessionHandle (from Authorization)
nonce             decoded RestNonce
proof             decoded HolderProof
request_id        decoded u32
method            "POST" (as received)
path              "/shamir/v1/request" (as received)
authority         configured canonical authority
audience          derived "rest:<authority>"
content_type      "application/msgpack"
body_sha256       SHA-256 of the exact transmitted body bytes
body_len          exact body length
```

It stamps `now_ns = UnixNanos::try_now()` (failure → `500`) and calls
`RestSessionVerifier::verify`. The verifier is expected to verify the holder
proof against the live session generation (transcript, §9), enforce the REST
audience, and **atomically consume the one-use nonce** against the still-live
generation, returning a `VerifiedRestSession` (`internal_identity`,
`user_id`, `credential_id`, `audience`).

| Verifier outcome | Status |
|---|---|
| `RestVerifyError::Unauthorized` | `401` |
| `RestVerifyError::Capacity` / `Unavailable` | `503` |

Then `RestDispatcher::dispatch(&session, request_id, body)` receives the
**unchanged** exact numeric body bytes:

| Dispatcher outcome | Status |
|---|---|
| `Ok(reply_bytes)` | `200`, `Content-Type: application/msgpack`, body = reply bytes |
| `Unsupported(Transaction / Cursor / Subscription / Replication / CredentialAdministration)` | `403` |
| `InvalidRequest` | `400` |
| `Internal` | `500` |

Unsupported operations are surfaced as typed
`RestUnsupportedOperation` values and never dispatched to the database.

## 8. Audience and Authority

- Audience format: `rest:<authority>` (prefix `rest:`).
- Canonical authority: non-empty, only ASCII lowercase letters, ASCII digits,
  and `: . - [ ]` (this admits IPv6 literals such as `[::1]:443`).
- Empty, uppercase, or other characters → `RestServerConfig::new` fails with
  `RestConfigError::InvalidAuthority`.
- The proof binds the **configured** authority and derived audience; the
  client `Host` header is never trusted.

## 9. Proof Transcript

Domain tag `SESSION_REST_REQUEST_V1 = "SHAMIR-SESSION-REST-REQUEST-v1"`,
proof version `1`. Every `bytes(x)` field is `u32_be(len(x)) ‖ x`:

```text
tag "SHAMIR-SESSION-REST-REQUEST-v1"
u8(1)                              proof version
bytes(handle_digest)               32 bytes
u64_be(generation)
bytes(generation_nonce)            32 bytes
bytes(request_nonce)               32 bytes
bytes(audience)                    "rest:<authority>"
bytes(authority)                   canonical lowercase authority
bytes(method)                      "POST"
bytes(path)                        "/shamir/v1/request"
bytes(content_type)                "application/msgpack"
u32_be(request_id)
bytes(body_sha256)                 SHA-256 of the exact body bytes
```

where `handle_digest = SHA-256("SHAMIR-SESSION-HANDLE-DIGEST-v1" ‖ handle_bytes)`
(32 bytes). The holder proves possession of the session key by an Ed25519
signature over this transcript (kind `1`) or an HMAC-SHA256 tag over it
(kind `2`).

Reference vectors: `crates/net/shamir-connect/test-vectors/rest_request_proof_v1.json`
and `.toml` (cases `ed25519_style_request_with_numeric_body` and
`ipv6_authority_max_request_id_empty_body`, with full `transcript_hex`,
`handle_wire`, `authorization_header`, `request_nonce_wire` and
`body_sha256_hex`).

## 10. One-Use Nonces (`rest_nonce`)

- A REST nonce is a fresh, unpredictable 32-byte value (`RestNonce`), issued
  **only over the authenticated control connection** (never over HTTP) via
  `RestNonceStore::issue(families, handle, expected_audience, now)` for a
  live family's **current generation**.
- At most **32** outstanding nonces per family. Occupancy is tracked by an
  atomic counter mirror per family; `scc::HashMap::len` is never used.
- TTL at most **30 seconds** (`with_limits` clamps both caps to the global
  maxima).
- Each issued record (`RestNonceRecord`) binds: handle digest, generation,
  generation nonce, audience, and expiry. A nonce issued for one family
  generation is invalid for another.

`RestNonceStore::consume(families, handle, nonce, expected_audience, now)`:

1. Admits the handle and snapshots the live generation.
2. Atomically **removes** the nonce from the family bucket — exactly one
   concurrent caller wins; every other caller gets `UnknownOrUsed`.
3. Expired (checked after removal, so the nonce is burned) → `Expired`.
4. Audience mismatch (record, expected, or snapshot) → `WrongAudience`.
5. Record handle digest / generation / generation nonce not matching the
   live snapshot → `StaleGeneration` (also re-checked on a fresh admission
   permit).
6. Family revocation removes the family and its handle index so a later
   consume fails admission (`UnknownHandle`, or `Revoked` if it raced with
   revocation); after rotation the old handle is unknown (`UnknownHandle`)
   and issuing on the new handle yields fresh nonces.

`cancel_family(identity)` drops all outstanding nonces for a family and
returns the removed occupancy. Expired nonces are pruned lazily at issue
time. The reference verifier checks the holder **proof before** calling
`consume`.

## 11. Response Wire Format

```text
HTTP/1.1 <code> <reason>\r\n
Content-Type: application/msgpack\r\n
Content-Length: <len>\r\n
Cache-Control: no-store\r\n
X-Content-Type-Options: nosniff\r\n
Strict-Transport-Security: max-age=31536000\r\n
Connection: close\r\n
[Allow: <method>\r\n]           only on 405
\r\n
<body bytes>                    empty for all errors
```

Status table (complete):

| Status | Trigger |
|---|---|
| 200 | ping; dispatched numeric reply |
| 400 | malformed head/target; missing Host; ping with body/`Expect`; `Expect` on request; malformed auth/nonce/proof/request-id; short body; dispatcher `InvalidRequest` |
| 401 | missing auth header; verifier `Unauthorized` |
| 403 | dispatcher `Unsupported(...)` |
| 404 | unknown path |
| 405 | wrong method on known path (+ `Allow: GET` or `Allow: POST`) |
| 408 | head or body read timeout |
| 411 | missing `Content-Length` on request |
| 413 | declared body length > `max_body_bytes` |
| 415 | missing/wrong `Content-Type`, or any `Content-Encoding` |
| 431 | head byte limit or header count exceeded |
| 500 | clock unavailable (`UnixNanos::try_now` failure) or dispatcher `Internal` |
| 503 | verifier `Capacity` or `Unavailable` |

I/O failures before/while reading produce **no response** (connection closed).

## 12. Reply Contract and Lost Writes

- The server **never retries** a dispatched operation on behalf of the
  client, and the transport **never resends** a request.
- If the client loses the response (disconnect/timeout after sending), the
  outcome is **UNKNOWN**.
- Retrying under the **same nonce** is rejected (`401`: nonce already used).
- Retrying under a **fresh nonce** may apply the write a second time.
- One-use nonce replay exclusion is **not** business-level exactly-once
  delivery. Clients must not automatically retry non-idempotent requests.

## 13. Explicitly Out of Scope

- No HTTP authentication / login / enrollment / credential-administration
  routes; no bearer tokens, cookies, or URL credentials.
- No service or monitoring endpoints beyond `/shamir/v1/ping`; other
  service/monitoring endpoints live elsewhere and are unchanged.
- No transactions, cursors, subscriptions, or replication.
- No redirects, no compression / `Content-Encoding`, no keep-alive,
  pipelining, or HTTP/2, no response streaming.
- No client-IP or forwarded-authority trust.
- No automatic retry by the server.

## 14. Source Map

- Transport: `crates/net/shamir-transport-http/src/` — `lib.rs`,
  `config.rs`, `dispatch.rs`, `route.rs`, `server.rs`,
  `framing/head.rs`, `framing/body.rs`.
- Nonce store and proof layout: `crates/net/shamir-connect/src/server/state/rest_nonce/`
  — `layout.rs` (paths, headers, header codecs), `audience.rs`
  (`rest:<authority>`), `nonce.rs` (`RestNonce`, records), `store.rs`
  (`RestNonceStore`), `transcript.rs` (proof transcript).
- Tests: `crates/net/shamir-transport-http/src/tests/` and
  `crates/net/shamir-connect/src/server/state/rest_nonce/tests/`.
- Related: session handle wire format (`ss1.` prefix, handle digest domain
  tag) in `crates/net/shamir-connect/src/common/model/session/handle.rs`.
