/**
 * Inner `SubscriptionData` bin union oracles — literals copied
 * verbatim from the frozen lane-1 Rust vectors
 * (`.../subscription_wire/tests/data_tests.rs` and
 * `refusal_tests.rs`), each named by its source test; re-verified
 * with a throwaway stdlib decoder before being committed.
 */

import { describe, expect, it } from 'vitest';
import {
  decodeSubscriptionData,
  encodeSubscriptionData,
} from '../data.js';
import { decodePush } from '../push.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// data_tests.rs RECORDS_HEX — §2 "Live Records": users put k=42 v7
const RECORDS_HEX = '81008500a57573657273010002a16b032a0407';
// data_tests.rs RECORDS_NO_VALUE_HEX — put v3, member id 3 absent
const RECORDS_NO_VALUE_HEX = '81008400a57573657273010002a16b0403';
// data_tests.rs RECORDS_PRESENT_NIL_HEX — id 3 present with c0
const RECORDS_PRESENT_NIL_HEX = '81008500a57573657273010002a16b03c00407';
// data_tests.rs KEYS_DELETE_HEX — four-field map, op 1, no value
const KEYS_DELETE_HEX = '81018400a57573657273010102a16b0309';
// data_tests.rs SNAPSHOT_RECORDS_HEX — value {"_id":"k"}, version 0
const SNAPSHOT_RECORDS_HEX = '81008500a57573657273010002a16b0381a35f6964a16b0400';
// data_tests.rs SNAPSHOT_KEYS_HEX
const SNAPSHOT_KEYS_HEX = '81018400a57573657273010002a16b0300';
// data_tests.rs REACTIVE_SUCCESS_HEX — bare BatchResponse
const REACTIVE_SUCCESS_HEX = '8102840007018002900405';
// data_tests.rs REACTIVE_ERROR_HEX — {3: {0: "x"}}
const REACTIVE_ERROR_HEX = '81038100a178';
// data_tests.rs the committed 60-byte populated BatchResponse body
const REACTIVE_SUCCESS_BODY_HEX = '8700070181a17581019002900381a16f81a1750104050586000101a9636f6d6d69747465640529062a07c308000681a364623082000301919201a16e';

describe('inner SubscriptionData union', () => {
  it('live_records variants decode with presence tracked', () => {
    const record = decodeSubscriptionData(hex(RECORDS_HEX));
    expect(record.variant).toBe('records');
    if (record.variant !== 'records') return;
    expect(record.table).toBe('users');
    expect(record.op).toBe('put');
    expect(record.key).toBe('k');
    expect(record.value).toBe(42);
    expect(record.valuePresent).toBe(true);
    expect(record.commitVersion).toBe(7);
    expect(encodeSubscriptionData(record)).toEqual(hex(RECORDS_HEX));
  });

  it('omitted_value vs present_nil are distinguished', () => {
    const absent = decodeSubscriptionData(hex(RECORDS_NO_VALUE_HEX));
    if (absent.variant !== 'records') throw new Error('expected records');
    expect(absent.valuePresent).toBe(false);
    expect(absent.value).toBeUndefined();
    expect(absent.commitVersion).toBe(3);

    const presentNil = decodeSubscriptionData(hex(RECORDS_PRESENT_NIL_HEX));
    if (presentNil.variant !== 'records') throw new Error('expected records');
    expect(presentNil.valuePresent).toBe(true);
    expect(presentNil.value).toBeNull();
    expect(encodeSubscriptionData(presentNil)).toEqual(hex(RECORDS_PRESENT_NIL_HEX));
  });

  it('keys_delete decodes without a value field', () => {
    const keys = decodeSubscriptionData(hex(KEYS_DELETE_HEX));
    expect(keys.variant).toBe('keys');
    if (keys.variant !== 'keys') return;
    expect(keys.op).toBe('delete');
    expect(keys.key).toBe('k');
    expect(keys.commitVersion).toBe(9);
    expect(encodeSubscriptionData(keys)).toEqual(hex(KEYS_DELETE_HEX));
  });

  it('snapshot rows reuse 0/1 with version 0 (data_tests.rs)', () => {
    const snapshot = decodeSubscriptionData(hex(SNAPSHOT_RECORDS_HEX));
    if (snapshot.variant !== 'records') throw new Error('expected records');
    expect(snapshot.commitVersion).toBe(0);
    expect(snapshot.value).toEqual({ _id: 'k' });
    const keysSnapshot = decodeSubscriptionData(hex(SNAPSHOT_KEYS_HEX));
    if (keysSnapshot.variant !== 'keys') throw new Error('expected keys');
    expect(keysSnapshot.commitVersion).toBe(0);
  });

  it('reactive success decodes the bare BatchResponse (data_tests.rs)', () => {
    const ok = decodeSubscriptionData(hex(REACTIVE_SUCCESS_HEX));
    expect(ok.variant).toBe('reactive-success');
    if (ok.variant !== 'reactive-success') return;
    const response = ok.response as { id?: unknown; execution_time_us?: unknown };
    expect(response.id).toBe(7);
    expect(response.execution_time_us).toBe(5);
    expect(encodeSubscriptionData(ok)).toEqual(hex(REACTIVE_SUCCESS_HEX));
  });

  it('populated_reactive_parity_is_sixty_bytes (data_tests.rs)', () => {
    const body = hex(REACTIVE_SUCCESS_BODY_HEX);
    expect(body.length).toBe(60);
    const full = new Uint8Array([0x81, 0x02, ...body]);
    const data = decodeSubscriptionData(full);
    expect(data.variant).toBe('reactive-success');
    if (data.variant !== 'reactive-success') return;
    const results = (data.response as { results?: Record<string, unknown> }).results ?? {};
    expect(Object.keys(results)).toContain('u');
    expect(encodeSubscriptionData(data)).toEqual(full);
  });

  it('reactive failure decodes the error text (data_tests.rs)', () => {
    const err = decodeSubscriptionData(hex(REACTIVE_ERROR_HEX));
    expect(err.variant).toBe('reactive-error');
    if (err.variant !== 'reactive-error') return;
    expect(err.error).toBe('x');
    expect(encodeSubscriptionData(err)).toEqual(hex(REACTIVE_ERROR_HEX));
  });

  it('two_layer_event: the outer bin payload decodes as the union root', () => {
    const frame = decodePush(hex('8400000101020203c413' + RECORDS_HEX));
    expect(frame.data).toBeDefined();
    const inner = decodeSubscriptionData(frame.data as Uint8Array);
    expect(inner.variant).toBe('records');
  });

  it('empty_data_bin_is_refused (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(new Uint8Array())).toThrow();
  });

  it('malformed_inner_data_is_refused (refusal_tests.rs)', () => {
    const bin = hex(RECORDS_HEX + '00');
    expect(() => decodeSubscriptionData(bin)).toThrow(/trailing/i);
  });

  it('data_field_rules_are_enforced (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(hex('81008500a57573657273010202a16b032a0407'))).toThrow(); // bad op tag 2
    expect(() => decodeSubscriptionData(hex('81018500a57573657273010102a16b032a0409'))).toThrow(); // Keys with value
    expect(() => decodeSubscriptionData(hex('81018400a57573657273010102a16b0403'))).toThrow(); // Keys with value hole
    expect(() => decodeSubscriptionData(hex('81008400a57573657273010002a16b0303'))).toThrow(); // Records missing version
  });

  it('db_root_wrapped_reactive_success_is_refused (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(hex('810281038100840007018002900405'))).toThrow();
  });

  it('unions_do_not_cross_decode (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(hex('81098200c30101'))).toThrow(); // grant into data
    expect(() => decodeSubscriptionData(hex('8103'))).toThrow(); // ReactiveError missing field
  });
});
