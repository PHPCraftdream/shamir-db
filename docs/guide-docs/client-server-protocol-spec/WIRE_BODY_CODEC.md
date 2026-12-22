# Numeric-only Database Wire

The compact numeric MessagePack wire is the only supported database request/reply wire. Only the numeric grammar is decoded; a string-keyed request or reply body is refused. The SDK presents named APIs to consumers and maps names to numeric ids through the dictionary; consumers do not handle wire numbers. The binding source of truth for numeric ids, field positions, and wire types is [wire-dictionary.json](wire-dictionary.json); numeric value semantics are specified in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

## Scope

The numeric dictionary applies to the database protocol roots documented there. It does not imply numeric encoding for non-database data or other protocols. Health/ready text responses, Prometheus exposition, and shell output remain readable text.

## Numeric message shape

The dictionary defines declaration-index variant ids and positional field ids. Unit variants use their numeric variant id; payload variants and struct fields follow the numeric grammar described by the dictionary and its semantics document. Consult the dictionary rather than constructing wire messages from named Rust/SDK identifiers.

## Function and validator artifacts

The `source` and `wasm` members of `create_function`, `check_function` and `create_validator`, and the result of `export_function`, are opaque values: Rust or `shamir` source text, and module bytes as base64 text. The protocol does not interpret them and reads no field names from them. They travel alone, in a batch and inside an application schema migration, and are bounded by the 16 MiB frame and by module admission (module at most 8 MiB, source at most 1 MiB).

A `call` result is different: it is guest output, not an artifact. A map in it crosses the wire only if every key is a registered field of the call's repo; otherwise the call is refused with `unknown_field_id`.

## Persistent files

Legacy bincode file families are rejected; the active durable formats use postcard. Readers do not fall back to bincode when postcard decoding fails. This concerns persisted files, not the MessagePack network wire.

## Protocol boundary

The database OQL/DDL exchange is numeric only: there is no named request or reply grammar, no fallback decode path, no body-codec negotiation header and no named-versus-numeric rollout switch.

Non-database interfaces and stored contracts keep their own representations: SCRAM authentication messages remain unchanged until the separate authentication migration; health/readiness text responses, Prometheus exposition, and shell output remain readable text; `/info` keeps its current MessagePack representation; durable and interchange artifacts (logical dumps, seed artifacts, backups) and local persistent contracts keep their existing bytes.
