/**
 * Request-directed grant slot oracles — literals copied verbatim from
 * the frozen lane-1 Rust vectors (`.../subscription_wire/tests/
 * grant_tests.rs`, `context_tests.rs`), re-verified with a throwaway
 * stdlib decoder. The hook half exercises the subscription context
 * bound into the `BatchResponse` adapter (`c4l/batch-response.ts`).
 */

import { describe, expect, it } from 'vitest';
import { checkGrant, decodeBatchGrantRoot, readGrantResultSlot } from '../grant-slot.js';
import { bindBatchGrantSlots, clearBatchGrantSlots, boundBatchGrantSlots } from '../../c4l/batch-response.js';
import { BATCH_RESPONSE_ADAPTER } from '../../c4l/batch-response.js';
import { StrictReader } from '../../../../primitives/reader.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// grant_tests.rs GRANT_ACTIVE_HEX — {9: {0: true, 1: 1, 2: 7}}
const GRANT_ACTIVE_HEX = '81098300c301010207';
// grant_tests.rs UNSUBSCRIBE_GRANT_HEX — {10: {0: true, 1: 7}}
const UNSUBSCRIBE_GRANT_HEX = '810a8200c30107';
// grant_tests.rs UNSUBSCRIBE_MAX_HEX — u64::MAX echo
const UNSUBSCRIBE_MAX_HEX = '810a8200c301cfffffffffffffffff';
// grant_tests.rs MINIMAL_BATCH_HEX_PREFIX/SUFFIX — DB root kind 3,
// alias `s`, holes 3/5/6 skipped, plan [], time 5.
const BATCH_RESPONSE_PREFIX_HEX = '8400070181a17382019004';
const BATCH_RESPONSE_SUFFIX_HEX = '02900405';
// The data lookalike `{"sub":7}` from context_tests.rs data_lookalike_never_registers.
const LOOKALIKE_HEX = '81a373756207';

/** Numeric-slot minimal Batch body: alias `s` carries `grantHex` at slot 4. */
function batchBodyWithGrantSlot(grantHex: string): Uint8Array {
  return hex(`${BATCH_RESPONSE_PREFIX_HEX}${grantHex}${BATCH_RESPONSE_SUFFIX_HEX}`);
}

describe('grant slot reader (context_tests.rs)', () => {
  it('granted_subscribe_slot_passes', () => {
    const reader = new StrictReader(hex(GRANT_ACTIVE_HEX));
    const checked = readGrantResultSlot(reader, { type: 'subscribe', sourcesCount: 1 });
    expect(checked.kind).toBe('subscribe');
    if (checked.kind === 'subscribe') {
      expect(checked.grant.sourcesCount).toBe(1n);
      expect(checked.sub).toBe(7);
    }
  });

  it('refused_subscribe_slot_passes_without_id', () => {
    const slot = hex('8201900481098300c3010103d92d') ;
    // full cap error text appended
    const text = new TextEncoder().encode('subscription limit reached (1 per connection)');
    const full = new Uint8Array([...slot, ...text]);
    const checked = readGrantResultSlot(new StrictReader(full), { type: 'subscribe' });
    if (checked.kind !== 'subscribe') throw new Error('expected subscribe');
    expect(checked.sub).toBeUndefined();
    expect(checked.grant.error).toBe('subscription limit reached (1 per connection)');
  });

  it('unsubscribe_slot_echoes_the_original_id', () => {
    const checked = readGrantResultSlot(
      new StrictReader(hex('82019004' + UNSUBSCRIBE_GRANT_HEX)),
      { type: 'unsubscribe', subId: 7 },
    );
    expect(checked).toEqual({ kind: 'unsubscribe', subId: 7 });
    const max = readGrantResultSlot(
      new StrictReader(hex('82019004' + UNSUBSCRIBE_MAX_HEX)),
      { type: 'unsubscribe', subId: 0xffff_ffff_ffff_ffffn },
    );
    expect(max).toEqual({ kind: 'unsubscribe', subId: 0xffff_ffff_ffff_ffffn });
  });

  it('sources_count_mismatch_is_refused', () => {
    expect(() =>
      readGrantResultSlot(new StrictReader(hex(GRANT_ACTIVE_HEX)), { type: 'subscribe', sourcesCount: 3 }),
    ).toThrow(/mismatch/i);
  });

  it('kind_and_id_mismatches_are_refused', () => {
    expect(() =>
      checkGrant({ type: 'subscribe' }, { tag: 10, grant: { unsubscribeGrant: true, subId: 0xffff_ffff_ffff_ffffn } }),
    ).toThrow(/mismatch/i);
    expect(() =>
      checkGrant({ type: 'unsubscribe', subId: 7 }, { tag: 9, grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7 } }),
    ).toThrow(/mismatch/i);
    expect(() =>
      checkGrant({ type: 'unsubscribe', subId: 9 }, { tag: 10, grant: { unsubscribeGrant: true, subId: 7 } }),
    ).toThrow(/mismatch/i);
  });

  it('data lookalike at a designated slot is refused, never registered', () => {
    expect(() =>
      readGrantResultSlot(new StrictReader(hex('82019004' + LOOKALIKE_HEX)), { type: 'subscribe' }),
    ).toThrow();
    expect(() =>
      readGrantResultSlot(new StrictReader(hex('82019004' + LOOKALIKE_HEX)), { type: 'unsubscribe', subId: 7 }),
    ).toThrow(/mismatch/i);
  });

  it('missing value member is refused', () => {
    expect(() =>
      readGrantResultSlot(new StrictReader(hex('810190')), { type: 'subscribe' }),
    ).toThrow();
  });
});

describe('numeric DB root with designated grant slots', () => {
  it('decodes the whole root and returns only the checked grants', () => {
    const body = batchBodyWithGrantSlot(GRANT_ACTIVE_HEX);
    const root = new Uint8Array([0x81, 0x03, ...body]);
    const checked = decodeBatchGrantRoot(root, new Map([['s', { type: 'subscribe', sourcesCount: 1 }]]));
    expect(checked.get('s')).toBeDefined();
    if (checked.get('s')?.kind === 'subscribe') {
      expect(checked.get('s')?.sub).toBe(7);
    }
  });

  it('refuses a count mismatch at the DB-root boundary', () => {
    const body = batchBodyWithGrantSlot(GRANT_ACTIVE_HEX);
    const root = new Uint8Array([0x81, 0x03, ...body]);
    expect(() =>
      decodeBatchGrantRoot(root, new Map([['s', { type: 'subscribe', sourcesCount: 3 }]])),
    ).toThrow();
  });

  it('refuses non-Batch roots and trailing bytes', () => {
    const body = batchBodyWithGrantSlot(GRANT_ACTIVE_HEX);
    expect(() => decodeBatchGrantRoot(new Uint8Array([0x81, 0x04, ...body]), new Map())).toThrow();
    const trailing = new Uint8Array([0x81, 0x03, ...body, 0x00]);
    expect(() => decodeBatchGrantRoot(trailing, new Map())).toThrow(/trailing/i);
  });
});

describe('BatchResponse adapter hook (c4l)', () => {
  it('a designated alias decodes its value slot through the grant reader', () => {
    const body = batchBodyWithGrantSlot(GRANT_ACTIVE_HEX);
    bindBatchGrantSlots(new Map([['s', { type: 'subscribe', sourcesCount: 1 }]]));
    try {
      const reader = new StrictReader(body);
      const decoded = BATCH_RESPONSE_ADAPTER.read(reader, 16) as { results: Record<string, unknown> };
      const slot = decoded.results['s'] as { kind?: string } | undefined;
      expect(slot?.kind).toBe('subscribe');
      reader.finish();
    } finally {
      clearBatchGrantSlots();
    }
    expect(boundBatchGrantSlots().size).toBe(0);
    // Without the binding the same bytes decode as the generic carrier.
    const reader = new StrictReader(body);
    expect(() => BATCH_RESPONSE_ADAPTER.read(reader, 16)).not.toThrow();
  });

  it('an unbound lookalike slot stays on the generic path (no format bleed)', () => {
    const body = batchBodyWithGrantSlot(LOOKALIKE_HEX);
    const reader = new StrictReader(body);
    expect(() => BATCH_RESPONSE_ADAPTER.read(reader, 16)).not.toThrow();
    bindBatchGrantSlots(new Map([['s', { type: 'subscribe' }]]));
    try {
      expect(() => BATCH_RESPONSE_ADAPTER.read(new StrictReader(body), 16)).toThrow();
    } finally {
      clearBatchGrantSlots();
    }
  });
});
