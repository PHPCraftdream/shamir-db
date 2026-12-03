/**
 * Round C4c-2 item 4: the `TransactionInfo` adapter — the hand-written serde
 * of `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`
 * (declaration lines 9-65, the permissive `Fields` Deserialize lines
 * 183-215), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * batch_side/transaction_info_tests.rs`. The exact literals below are the
 * oracle's own byte arrays: POPULATED_NUMERIC/POPULATED_NAMED (lines 5-19),
 * MINIMAL_NUMERIC (20-22), VALID_INDETERMINATE (28-32), the visibility
 * frames (204-245) and the rejection cases of the malformed-fields test
 * (115-187). Validated against the actual Rust decode/re-encode in CI.
 */

import { describe, expect, it } from 'vitest';

import { TRANSACTION_INFO_ADAPTER } from '../../impl/c4c2/transaction-info.js';
import { getAdapter } from '../../registry.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC } from '../../../root/nested.js';

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function decode(hex: string, budget = 4): unknown {
  return TRANSACTION_INFO_ADAPTER.read(new StrictReader(bytesOf(hex)), budget);
}

function encodeRoundTrip(value: Record<string, unknown>, hex: string): void {
  const writer = new WireWriter();
  TRANSACTION_INFO_ADAPTER.write(writer, value, 4);
  expect(hexOf(writer.finish())).toBe(hex);
  // The decode side fills every absent optional member with `null`.
  expect(decode(hex)).toEqual({
    reason: null,
    abort_code: null,
    error: null,
    snapshot_version: null,
    commit_version: null,
    visibility: null,
    ...value,
  });
}

/** Assert a hex frame is rejected with exactly the given error class. */
function expectRejected(hex: string, kind: WireStrictError['kind']): void {
  try {
    decode(hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

describe('TransactionInfo adapter (round C4c-2 item 4)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('TransactionInfo')).toBe(TRANSACTION_INFO_ADAPTER);
    expect(TRANSACTION_INFO_ADAPTER.typeName).toBe('TransactionInfo');
    expect(SLICE_CODEC.owns('TransactionInfo')).toBe(true);
  });

  it('pins the exact oracle bytes of POPULATED_NUMERIC (aborted, ids 0-7, no visibility)', () => {
    // Oracle lines 5-9: map8 — tx_id 7, "aborted", "why-2", "code-3",
    // "err-4", snapshot 5, commit 6, materialized FALSE (07 c2).
    const hex = '88000701a761626f7274656402a57768792d3203a6636f64652d3304a56572722d340505060607c2';
    encodeRoundTrip(
      {
        tx_id: 7n,
        status: 'aborted',
        reason: 'why-2',
        abort_code: 'code-3',
        error: 'err-4',
        snapshot_version: 5n,
        commit_version: 6n,
        materialized: false,
      },
      hex,
    );
    // The decode side restores absent id 8 as None.
    expect(decode(hex)).toEqual({
      tx_id: 7n,
      status: 'aborted',
      reason: 'why-2',
      abort_code: 'code-3',
      error: 'err-4',
      snapshot_version: 5n,
      commit_version: 6n,
      materialized: false,
      visibility: null,
    });
  });

  it('pins MINIMAL_NUMERIC: optional ids 2-6 and 8 are absent, id 7 always serializes true', () => {
    // Oracle lines 20-27: map3 — tx_id 1, "aborted", materialized true.
    const hex = '83000101a761626f7274656407c3';
    encodeRoundTrip({ tx_id: 1n, status: 'aborted', materialized: true }, hex);
    // The same bytes decode with every optional member as None.
    expect(decode(hex)).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
  });

  it('applies the materialized true default when id 7 is omitted entirely (oracle lines 93-101)', () => {
    const decoded = decode('82000101a761626f72746564') as { materialized?: boolean };
    expect(decoded.materialized).toBe(true);
    // The default is INVISIBLE on encode: an absent materialized encodes as true.
    const writer = new WireWriter();
    TRANSACTION_INFO_ADAPTER.write(writer, { tx_id: 1n, status: 'aborted' }, 4);
    expect(hexOf(writer.finish())).toBe('83000101a761626f7274656407c3');
  });

  it('pins VALID_INDETERMINATE: attempted version present, no visibility, no reason', () => {
    // Oracle lines 28-32: indeterminate(8, 9, 10) — ids 0,1,4,5,6,7.
    const hex = '86000801ad696e64657465726d696e61746504b377616c5f6f7574636f6d655f756e6b6e6f776e0509060a07c2';
    encodeRoundTrip(
      {
        tx_id: 8n,
        status: 'indeterminate',
        error: 'wal_outcome_unknown',
        snapshot_version: 9n,
        commit_version: 10n,
        materialized: false,
      },
      hex,
    );
  });

  it('pins the exact oracle bytes of TransactionInfo::committed(1, 41, 42, true)', () => {
    // The response oracle value (response_tests.rs lines 286-288): map6 —
    // ids 0, 1, 5, 6, 7, 8; id 7 true still serialized; visibility bare 00.
    const hex = '86000101a9636f6d6d69747465640529062a07c30800';
    encodeRoundTrip(
      {
        tx_id: 1n,
        status: 'committed',
        snapshot_version: 41n,
        commit_version: 42n,
        materialized: true,
        visibility: 'visible',
      },
      hex,
    );
  });

  it('keeps id 8 for visibility and rides the slice codec for Pending (oracle lines 190-245)', () => {
    // Oracle pending_numeric lines 237-240: id 8 = {1: {0:5, 1:6, 2:0}} —
    // Pending variant 1, Timeout unit variant 0 of VisibilityPendingReason.
    const hex = '84000301a9636f6d6d697474656407c308810183000501060200';
    encodeRoundTrip(
      {
        tx_id: 3n,
        status: 'committed',
        materialized: true,
        visibility: { variant: 'pending', visible_through: 5, blocking_version: 6, reason: 'timeout' },
      },
      hex,
    );
    expect(decode(hex)).toEqual({
      tx_id: 3n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: { variant: 'pending', visible_through: 5, blocking_version: 6, reason: 'timeout' },
    });
  });

  it('encodes an explicit None optional by OMITTING the id, never as nil', () => {
    const writer = new WireWriter();
    TRANSACTION_INFO_ADAPTER.write(
      writer,
      { tx_id: 1n, status: 'aborted', reason: null, abort_code: null, error: null, visibility: null, materialized: true },
      4,
    );
    expect(hexOf(writer.finish())).toBe('83000101a761626f7274656407c3');
  });

  it('parses unknown numeric ids permissively (oracle lines 141-149), even repeated ones', () => {
    // {9: nil} decodes to minimal(); a repeated unknown id stays harmless.
    // Regression (C4c-2 fix): the loop consumes exactly the declared map
    // entries — an unknown id is one entry, so decoding STOPS at the header
    // count instead of reading another (absent) entry past the map.
    expect(
      decode('84000101a761626f7274656409c009c2'),
    ).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
  });

  it('rejects wrong types, missing required members and duplicate known ids with the decode class', () => {
    // Oracle lines 116-121.
    expectRejected('8200010101', 'decode'); // status is an integer
    expectRejected('810001', 'decode'); // missing_status
    expectRejected('830001000201a761626f72746564', 'decode'); // duplicate id 0
    expectRejected('9201a761626f72746564', 'positional-struct'); // positional array
    // Scalar markers at the struct site: the impl remaps the scalar-header
    // invalid-shape to decode (strict_ids.rs lines 91-110).
    expectRejected('c0', 'decode'); // a complete nil scalar instead of a struct
    expectRejected('a178', 'decode'); // a complete string scalar instead of a struct
  });

  it('enforces the post-decode v3 validate() contract with the decode class (oracle lines 160-187)', () => {
    // committed without visibility.
    expectRejected('82000101a9636f6d6d6974746564', 'decode');
    // indeterminate with a reason (oracle lines 164-167: id 2 "x", id 6 = 3).
    expectRejected('84000101ad696e64657465726d696e61746502a1780603', 'decode');
    // indeterminate without commit_version.
    expectRejected('82000101ad696e64657465726d696e617465', 'decode');
    // an unknown status string.
    expectRejected('82000101a56f74686572', 'decode');
    // committed with a reason (the oracle only samples the visibility-less
    // case; the same `_ => Err` arm covers it).
    expectRejected('83000101a9636f6d6d697474656402a178', 'decode');
    // committed with a Pending visibility whose arithmetic is off
    // (blocking_version != visible_through + 1, visibility_state.rs lines 25-40).
    expectRejected('84000101a9636f6d6d697474656407c308810183000501070200', 'decode');
  });

  it('rejects budget exhaustion and non-object named-form values', () => {
    expect(() => TRANSACTION_INFO_ADAPTER.read(new StrictReader(bytesOf('83000101a761626f7274656407c3')), 0))
      .toThrowError(/depth budget/);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), null, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), [], 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { status: 'aborted' }, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n }, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 'aborted', extra: 1 }, 4))
      .toThrowError(/undeclared field/);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: -1, status: 'aborted' }, 4))
      .toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 7 }, 4))
      .toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 'aborted', materialized: 1 }, 4))
      .toThrowError(TypeError);
  });
});
