/**
 * Typed errors of the strict wire-dictionary decoder (TS mirror of
 * `crates/query/shamir-query-types/src/wire/codec/strict_ids.rs::StrictIdsError`).
 *
 * Exactly five classes, matched to the Rust variants:
 *   decode              <- StrictIdsError::Decode(_)
 *   invalid-identifier  <- StrictIdsError::InvalidIdentifier
 *   multiple-entries    <- StrictIdsError::MultipleEntries
 *   invalid-shape       <- StrictIdsError::InvalidShape
 *   positional-struct   <- StrictIdsError::PositionalStruct
 */

export type WireStrictErrorKind =
  | 'decode'
  | 'invalid-identifier'
  | 'multiple-entries'
  | 'invalid-shape'
  | 'positional-struct';

/** Error thrown by the strict reader and the wire enum helpers. */
export class WireStrictError extends Error {
  /** Discriminant mirroring one of the five Rust `StrictIdsError` variants. */
  readonly kind: WireStrictErrorKind;

  constructor(kind: WireStrictErrorKind, message: string) {
    super(message);
    this.name = 'WireStrictError';
    this.kind = kind;
  }
}
