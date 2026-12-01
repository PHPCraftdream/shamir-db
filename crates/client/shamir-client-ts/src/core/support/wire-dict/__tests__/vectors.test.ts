/**
 * Acceptance item 4: the TypeScript side of the shared numeric wire vectors
 * (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`,
 * the SAME file the Rust `vector_tests.rs` asserts).
 *
 * Every accept vector is decoded through the generic `StrictReader.readValue()`
 * + `finish()` with integer map keys preserved as integers, then re-encoded
 * with `WireWriter.writeValue()` and compared byte for byte with the hex.
 *
 * Every reject vector is contract-shaped for unit id 0 / payload id 1 (the
 * shared contract of `wire/codec/tests/derive/typed_error_contract.rs`) and is
 * run through `readExternalEnum`, asserting `WireStrictError` and its `kind`.
 *
 * All failures are collected into ONE assertion message.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError, type WireStrictErrorKind } from '../errors.js';
import { StrictReader, readExternalEnum, type ExternalEnumVariant, type WireValue } from '../reader.js';
import { WireWriter } from '../writer.js';

/** One record of `numeric_vectors.json`. */
interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** Parse a lowercase, space-free hex string into bytes; throws on malformed input. */
function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

/** Lowercase hex dump with spaces, for assertion messages. */
function spaced(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join(' ');
}

/** Decode one accept vector through the generic reader and re-encode it. */
function reEncode(bytes: Uint8Array): Uint8Array {
  const reader = new StrictReader(bytes);
  const value: WireValue = reader.readValue();
  reader.finish();
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/** The shared contract shape: unit variant id 0, payload variant id 1. */
const CONTRACT_VARIANTS: readonly ExternalEnumVariant<boolean>[] = [
  { id: 0, unit: true },
  // The shared contract's payload variant id 1 decodes a bool (FilterValue's
  // Bool variant), so the payload must be read type-specific via readBool():
  // a non-bool payload then fails with the typed `decode` kind, matching the
  // Rust `StrictIdsError::Decode` for the wrong-payload-type vector.
  { id: 1, unit: false, readPayload: (reader: StrictReader) => reader.readBool() },
];

const ERROR_KINDS: readonly WireStrictErrorKind[] = [
  'decode',
  'invalid-identifier',
  'multiple-entries',
  'invalid-shape',
  'positional-struct',
];

const accepts = vectors.filter((vector) => vector.kind === 'accept');
const rejects = vectors.filter((vector) => vector.kind === 'reject');

describe('shared numeric vectors: fixture integrity', () => {
  it('loads the shared JSON and finds vectors on both sides', () => {
    expect(vectors.length).toBeGreaterThan(0);
    expect(accepts.length).toBeGreaterThan(0);
    expect(rejects.length).toBe(13);
  });

  it('every vector name is unique', () => {
    const seen = new Set<string>();
    const duplicates: string[] = [];
    for (const vector of vectors) {
      if (seen.has(vector.name)) {
        duplicates.push(vector.name);
      }
      seen.add(vector.name);
    }
    expect(duplicates).toEqual([]);
  });

  it('every reject vector names a known error kind', () => {
    const unknown = rejects.filter((vector) => !ERROR_KINDS.includes(vector.error as WireStrictErrorKind));
    expect(unknown.map((vector) => `${vector.name}: ${String(vector.error)}`)).toEqual([]);
  });
});

describe('shared numeric vectors: accept vectors round trip byte for byte', () => {
  it('every accept vector re-encodes to exactly its hex', () => {
    const failures: string[] = [];
    for (const vector of accepts) {
      try {
        const bytes = bytesOfHex(vector.hex);
        const actual = hexOf(reEncode(bytes));
        if (actual !== vector.hex) {
          failures.push(
            `${vector.name} (${vector.family}/${vector.type}): expected ${vector.hex}, re-encoded ${actual}`,
          );
        }
      } catch (error) {
        failures.push(`${vector.name} (${vector.family}/${vector.type}): ${String(error)}`);
      }
    }
    expect(failures, `${accepts.length} accept vectors`).toEqual([]);
  });

  it('integer map keys survive as integers and entries keep wire order', () => {
    // filter-eq-string = fixmap(1) {0: fixmap(1) {0: fixarray(1) ["x"], ...}}
    const vector = vectors.find((candidate) => candidate.name === 'filter-eq-string');
    expect(vector).toBeDefined();
    const reader = new StrictReader(bytesOfHex(vector!.hex));
    const value = reader.readValue();
    reader.finish();
    const outer = value as { entries: { key: unknown; value: unknown }[] };
    expect(typeof outer.entries[0]!.key).toBe('number');
    const inner = outer.entries[0]!.value as { entries: { key: unknown }[] };
    expect(typeof inner.entries[0]!.key).toBe('number');
  });
});

describe('shared numeric vectors: reject vectors throw the typed error', () => {
  it('every reject vector throws WireStrictError with the JSON error kind', () => {
    const failures: string[] = [];
    for (const vector of rejects) {
      const reader = new StrictReader(bytesOfHex(vector.hex));
      try {
        const value = readExternalEnum(reader, CONTRACT_VARIANTS);
        reader.finish();
        failures.push(`${vector.name}: expected ${String(vector.error)}, decoded ${JSON.stringify(value)}`);
      } catch (error) {
        if (!(error instanceof WireStrictError)) {
          failures.push(`${vector.name}: expected WireStrictError(${String(vector.error)}), got ${String(error)}`);
        } else if (error.kind !== vector.error) {
          failures.push(`${vector.name}: expected kind ${String(vector.error)}, got ${error.kind}`);
        }
      }
    }
    expect(failures, `${rejects.length} reject vectors`).toEqual([]);
  });

  it('the thrown errors really are WireStrictError instances (spot check)', () => {
    const vector = rejects.find((candidate) => candidate.name === 'reject-trailing-bytes');
    expect(vector).toBeDefined();
    const reader = new StrictReader(bytesOfHex(vector!.hex));
    readExternalEnum(reader, CONTRACT_VARIANTS);
    expect(() => reader.finish()).toThrowError(WireStrictError);
    expect(spaced(bytesOfHex(vector!.hex))).toBe('00 ff');
  });
});
