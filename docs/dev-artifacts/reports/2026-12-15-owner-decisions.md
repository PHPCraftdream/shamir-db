# Owner decisions 2026-12-15: numeric scope and authentication

Answers to the open questions Q1-Q7 of `2026-12-14-numeric-only-plan.md` (section 5) and the
new question Q8, as given by the owner on 2026-12-15. Binding.

## Principle

1. The OQL and DDL channel is numeric only. Requests carry the static language keys as
   numbers; replies to OQL/DDL requests (results, errors, subscription pushes) are numeric
   too, because a third-party consumer could not use them anyway without the client mapping
   rules. There is one version of OQL/DDL on the wire, no named variant. Client libraries
   map names to numbers; the server needs no mapping.
2. Plain objects are returned only by the service and monitoring REST endpoints, which are
   not OQL/DDL. They stay as they are.
3. User data keys (record field names chosen by the user) are not mapped to numbers by this
   program.

## Derived answers

| Question | Decision |
|---|---|
| Q1 outer envelope (request, response, error, push roles of the OQL/DDL channel) | Numeric: part of the OQL/DDL channel (lane B4). |
| Q2 authentication | Asymmetric key login plus password login (SCRAM, kept), both issuing a session token with nonce and rotation. API tokens are removed. Before 0.1.0. Auth messages are not OQL/DDL: the current SCRAM wire stays as is until the new design lands. |
| Q3 health/ready, Prometheus, `/info` | Service and monitoring endpoints: plain objects as they are, no change. |
| Q4 napi JS-to-addon buffers | OQL/DDL parts are numeric, as everywhere; nothing else changes. |
| Q5 shell output, SDK property names | Readable names for people; hidden named byte round trips removed. |
| Q6 replication Pull events | Numeric: server-to-server channel carrying OQL/DDL operations (lane B5). Stored history and seed artifacts are not changed. |
| Q7 WASM, catalogue, journal, HMAC, ticket local contracts | Not part of this program; unchanged. |
| Q8 optimized writes for API-token clients | Moot: API tokens are removed. The restriction stays until removal. |

## Consequences

1. Lanes B4 (numeric envelope roles) and B5 (replication event interior) are unblocked.
2. No further investment in numeric token login or token binding: those paths are removed
   with the API tokens.
3. A new authentication program starts before 0.1.0: design first (asymmetric key login,
   session token with nonce and rotation, browser story, API token removal plan), then
   implementation lanes.
