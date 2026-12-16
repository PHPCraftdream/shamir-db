# Numeric-only Database Wire

The compact numeric MessagePack wire is the only supported database request/reply wire. Named request and reply bodies do not exist on this branch. The SDK presents named APIs to consumers and maps names to numeric ids through the dictionary; consumers do not handle wire numbers. The binding source of truth for numeric ids, field positions, and wire types is [wire-dictionary.json](wire-dictionary.json); numeric value semantics are specified in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

## Scope

The numeric dictionary applies to the database protocol roots documented there. It does not imply numeric encoding for non-database data or other protocols. Health/ready text responses, Prometheus exposition, and shell output remain readable text.

## Numeric message shape

The dictionary defines declaration-index variant ids and positional field ids. Unit variants use their numeric variant id; payload variants and struct fields follow the numeric grammar described by the dictionary and its semantics document. Consult the dictionary rather than constructing wire messages from named Rust/SDK identifiers.

## Persistent files

Legacy bincode file families are rejected; the active durable formats use postcard. Readers do not fall back to bincode when postcard decoding fails. This concerns persisted files, not the MessagePack network wire.

## Owner questions

Outer envelope headers, authentication, observability details, addon Buffer ABI, shell output, replication event metadata, and local contracts remain subject to owner decision. Where a page depends on them, document current branch behavior verified against production code and mark that statement: "Status: subject to owner decision, see open questions."
