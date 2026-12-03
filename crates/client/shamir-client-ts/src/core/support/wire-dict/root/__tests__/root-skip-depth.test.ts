import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../../ids/generated/ids.gen.js';
import { MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, StrictReader } from '../../primitives/reader.js';
import { SLICE_STRUCTS } from '../../ids/generated/nested.gen.js';
import { readSliceValue, SLICE_CODEC } from '../nested.js';
import { readStructPayload } from '../payload.js';
import { decodeDbRequest } from '../request.js';
import { decodeDbResponse } from '../response.js';
import type { RootStructField } from '../common.js';

interface SliceStructTable {
  readonly fields: readonly RootStructField[];
}

const SLICE_STRUCT_TABLES = SLICE_STRUCTS as unknown as Readonly<Record<string, SliceStructTable>>;

interface RootVariant {
  readonly id: number;
  readonly unit: boolean;
}

const REQUEST_IDS = DB_REQUEST_IDS as unknown as Readonly<Record<string, RootVariant>>;
const RESPONSE_IDS = DB_RESPONSE_IDS as unknown as Readonly<Record<string, RootVariant>>;
const REQUEST_FIELDS = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;
const RESPONSE_FIELDS = DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;

function bytes(...parts: readonly (readonly number[] | Uint8Array)[]): Uint8Array {
  const length = parts.reduce((sum, part) => sum + part.length, 0);
  const out = new Uint8Array(length);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function deepArrays(depth: number): Uint8Array {
  const out = new Uint8Array(depth + 1);
  out.fill(0x91, 0, depth);
  out[depth] = 0xc0;
  return out;
}

function rootPayload(variantId: number, payload: Uint8Array): Uint8Array {
  return bytes([0x81, variantId], payload);
}

function payloadMap(...entries: readonly (readonly [number, Uint8Array])[]): Uint8Array {
  const body: number[][] = [[0x80 | entries.length]];
  for (const [key, value] of entries) body.push([key], Array.from(value));
  return bytes(...body);
}

function assertDepthError(run: () => unknown, what: string, slice = false): void {
  try {
    run();
    expect.unreachable('over-budget nesting must be rejected');
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect(error).toMatchObject({
      name: 'WireStrictError',
      kind: 'decode',
      message: `${what}: nested ${slice ? 'slice ' : ''}depth budget exceeded`,
    });
    expect(error).not.toBeInstanceOf(RangeError);
  }
}

function unsupportedFrame(variantId: number, payload: Uint8Array): Uint8Array {
  return rootPayload(variantId, payloadMap([0, payload], [1, new Uint8Array([9])]));
}

function assertWireError(run: () => unknown): void {
  try {
    run();
    expect.unreachable('malformed typed input must be rejected');
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect(error).toMatchObject({ name: 'WireStrictError', kind: 'decode' });
    expect(error).not.toBeInstanceOf(RangeError);
  }
}

function shapeStatsRow(shapeHex: Uint8Array): Uint8Array {
  return payloadMap([0, shapeHex], [1, new Uint8Array([0])], [2, new Uint8Array([0])], [3, new Uint8Array([0])]);
}

function shapeStatsPage(rows: Uint8Array): Uint8Array {
  return payloadMap(
    [0, rows],
    [1, payloadMap([0, new Uint8Array([0])], [1, new Uint8Array([0])], [2, new Uint8Array([0])])],
    [2, new Uint8Array([0])], [3, new Uint8Array([0xc2])],
  );
}




describe('root skip depth budget', () => {
  it('keeps the typed-slice and physical skip bounds distinct', () => {
    expect(SLICE_DEPTH_BUDGET).toBe(4);
    expect(MAX_SKIP_DEPTH).toBe(256);
  });

  it('accepts the generated CreateReplicationProfileOp chain at exactly SLICE_DEPTH_BUDGET levels through the payload layer and rejects one level less', () => {
    // Budget accounting: SLICE_DEPTH_BUDGET = 4 levels = the outer struct/payload
    // layer (1) plus the three nested slice types of the generated graph
    // CreateReplicationProfileOp → ReplStream → ReplScope (3). The keyed-payload
    // entry stands for the outer two levels (root payload + Create's own struct
    // map), so it carries exactly the remaining 2 levels for ReplStream and
    // ReplScope — the boundary value.
    const createFields = SLICE_STRUCT_TABLES['CreateReplicationProfileOp']?.fields;
    if (createFields === undefined) throw new Error('generated slice table changed');
    expect(createFields[1]?.type).toBe('ReplStream');
    const encoded = payloadMap([0, new Uint8Array([0xa2, 0x64, 0x62])], [1, bytes([0x91], payloadMap(
      [0, payloadMap([0, new Uint8Array([0xa2, 0x64, 0x62])])],
    ))]);
    const payloadDepth = SLICE_DEPTH_BUDGET - 2;
    expect(readStructPayload(new StrictReader(encoded), createFields, SLICE_CODEC, payloadDepth)).toMatchObject({
      create_replication_profile: 'db',
      streams: [{ scope: { db: 'db', repo: null, table: null }, direction: 'pull', mode: 'read_only' }],
    });
    assertDepthError(
      () => readStructPayload(new StrictReader(encoded), createFields, SLICE_CODEC, payloadDepth - 1),
      'ReplScope',
      true,
    );
    assertDepthError(
      () => readSliceValue(new StrictReader(encoded), 'CreateReplicationProfileOp', SLICE_DEPTH_BUDGET - 2),
      'ReplScope',
      true,
    );
  });

  it('skips an unknown field at 256 containers and resumes at the following known member', () => {
    const variant = REQUEST_IDS['create_scram_user'];
    const fields = REQUEST_FIELDS['create_scram_user'];
    if (variant === undefined || fields === undefined) throw new Error('generated request tables changed');
    const frame = (depth: number): Uint8Array => rootPayload(variant.id, payloadMap(
      [4, deepArrays(depth)], [0, new Uint8Array([0xa1, 0x61])], [1, new Uint8Array([0xa1, 0x70])],
      [2, new Uint8Array([0x90])], [3, new Uint8Array([0xc0])],
    ));
    expect(decodeDbRequest(frame(MAX_SKIP_DEPTH))).toMatchObject({ op: 'create_scram_user', name: 'a', password: 'p' });
    expect(fields[0]?.wire).toBe('name');
    assertDepthError(() => decodeDbRequest(frame(MAX_SKIP_DEPTH + 1)), 'create_scram_user');
  });

  it('skips unsupported payload entries at 256 containers before raising the unsupported variant', () => {
    const unsupported = REQUEST_IDS['execute'];
    if (unsupported === undefined) throw new Error('generated execute id missing');
    const frame = (depth: number): Uint8Array => unsupportedFrame(unsupported.id, deepArrays(depth));
    expect(() => decodeDbRequest(frame(MAX_SKIP_DEPTH))).toThrowError(
      expect.objectContaining({ name: 'UnsupportedRootVariantError', root: 'DbRequest', variant: 'execute' }),
    );
    assertDepthError(() => decodeDbRequest(frame(MAX_SKIP_DEPTH + 1)), 'execute');
  });

  it('rejects 100,000 nested arrays iteratively in unknown and unsupported skips and known typed slices', () => {
    const deep = deepArrays(100_000);
    const unknown = REQUEST_IDS['create_scram_user'];
    const unsupported = REQUEST_IDS['execute'];
    const known = RESPONSE_IDS['shape_stats_page'];
    if (unknown === undefined || unsupported === undefined || known === undefined || RESPONSE_FIELDS['shape_stats_page'] === undefined) {
      throw new Error('generated tables changed');
    }
    const knownFields = RESPONSE_FIELDS['shape_stats_page'];
    if (knownFields === undefined) throw new Error('generated response fields changed');
    expect(knownFields[0]?.type).toBe('ShapeStatsPage');
    const unknownFrame = rootPayload(unknown.id, payloadMap(
      [4, deep], [0, new Uint8Array([0xa1, 0x61])], [1, new Uint8Array([0xa1, 0x70])],
      [2, new Uint8Array([0x90])], [3, new Uint8Array([0xc0])],
    ));
    assertDepthError(() => decodeDbRequest(unknownFrame), 'create_scram_user');
    assertDepthError(() => decodeDbRequest(unsupportedFrame(unsupported.id, deep)), 'execute');
    const nested = rootPayload(known.id, payloadMap([0, shapeStatsPage(bytes([0x91], shapeStatsRow(deep)))]));
    assertWireError(() => decodeDbResponse(nested));
  });

  it('rejects a known root terminal mismatch as decode without labeling it a slice-depth failure', () => {
    const variant = REQUEST_IDS['create_scram_user'];
    const fields = REQUEST_FIELDS['create_scram_user'];
    if (variant === undefined || fields === undefined) throw new Error('generated request tables changed');
    expect(fields[0]?.wire).toBe('name');
    const frame = rootPayload(variant.id, payloadMap([0, deepArrays(100_000)]));
    expect(() => decodeDbRequest(frame)).toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('skips a wide unknown array and remains aligned for the next known field', () => {
    const variant = RESPONSE_IDS['tx_rolled_back'];
    if (variant === undefined) throw new Error('generated response id missing');
    const siblingCount = 5_000;
    const siblings = new Uint8Array(siblingCount + 3);
    siblings[0] = 0xdc;
    siblings[1] = siblingCount >> 8;
    siblings[2] = siblingCount & 0xff;
    siblings.fill(0, 3);
    const frame = rootPayload(variant.id, payloadMap([1, siblings], [0, new Uint8Array([9])]));
    expect(decodeDbResponse(frame)).toEqual({ kind: 'tx_rolled_back', tx_handle: 9 });
  });
});
