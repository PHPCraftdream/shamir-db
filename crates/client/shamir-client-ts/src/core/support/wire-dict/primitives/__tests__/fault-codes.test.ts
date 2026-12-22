import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import {
  MAX_WIRE_FAULT_CODE,
  WIRE_FAULT_CODE_INPUT_ALIASES,
  WIRE_FAULT_CODE_LABELS,
  wireFaultCodeFromLabel,
  wireFaultLabel,
  wireFaultLabelFromCode,
} from '../fault-codes.js';
import {
  FAULT_CODE_CLIENT_ACTION,
  FAULT_CODE_TEXT,
  faultCodeClientAction,
} from '../../../errors.js';

describe('shared WireFaultCode label table (0..=59)', () => {
  it('matches the Rust WireFaultCode::label table', () => {
    const rustSource = readFileSync(new URL(
      '../../../../../../../../query/shamir-query-types/src/wire/scalars/wire_fault.rs',
      import.meta.url,
    ), 'utf8');
    const rustLabels = Array.from(
      rustSource.matchAll(/Self::\w+\s*=>\s*"([a-z0-9_]+)"/g),
      (match) => match[1]!,
    );
    expect(rustLabels).toHaveLength(60);
    expect(rustLabels).toEqual(WIRE_FAULT_CODE_LABELS);
    expect(WIRE_FAULT_CODE_LABELS.slice(34)).toEqual([
      'cursor_expired',
      'cursor_limit_exceeded',
      'cursor_page_too_large',
      'cursor_temporal_not_supported',
      'unknown_db',
      'unknown_repo',
      'unknown_table',
      'cursor_not_found',
      'not_found',
      'exists',
      'still_referenced',
      'online_export_not_found',
      'online_export_unavailable',
      'online_export_already_running',
      'online_export_scope_unavailable',
      'backup_already_running',
      'backup_unavailable',
      'migration_restart_required',
      'migration_state_changed',
      'migration_residual_lag',
      'replication_destination_bound',
      'replication_destination_quarantined',
      'pending_creation_barrier',
      'index_drain_in_progress',
      'server_shutting_down',
      'result_too_large',
    ]);
  });

  it('matches the Node wrapper FAULT_CODE_NAMES table', () => {
    const wrapperSource = readFileSync(new URL(
      '../../../../../../../../client/shamir-client-node/js/wrapper.js',
      import.meta.url,
    ), 'utf8');
    const block = /const FAULT_CODE_NAMES = \{([\s\S]*?)\};/.exec(wrapperSource);
    expect(block).not.toBeNull();
    const nodeNames = new Map<number, string>();
    for (const match of block![1]!.matchAll(/(\d+):\s*'([a-z0-9_]+)'/g)) {
      nodeNames.set(Number(match[1]), match[2]!);
    }
    expect(nodeNames.size).toBe(WIRE_FAULT_CODE_LABELS.length);
    for (let code = 0; code <= MAX_WIRE_FAULT_CODE; code += 1) {
      expect(nodeNames.get(code)).toBe(WIRE_FAULT_CODE_LABELS[code]);
    }
  });

  it('pins the maximum code and folds decoded numeric faults', () => {
    expect(MAX_WIRE_FAULT_CODE).toBe(59);
    expect(wireFaultLabel({ code: 34 })).toBe('cursor_expired');
    expect(wireFaultLabel({ code: 38 })).toBe('unknown_db');
    expect(wireFaultLabel({ code: 41 })).toBe('cursor_not_found');
    expect(wireFaultLabel({ code: 59 })).toBe('result_too_large');
    expect(wireFaultLabel({ code: 60 })).toBeUndefined();
    expect(wireFaultLabel('cursor_expired')).toBeUndefined();
    expect(wireFaultLabel(null)).toBeUndefined();
    expect(wireFaultLabel({ code: 1.5 })).toBeUndefined();
    expect(wireFaultLabelFromCode(59)).toBe('result_too_large');
    expect(wireFaultLabelFromCode(60)).toBeUndefined();
  });

  it.each([
    [38, 'unknown_db'],
    [39, 'unknown_repo'],
    [40, 'unknown_table'],
    [41, 'cursor_not_found'],
    [42, 'not_found'],
    [43, 'exists'],
    [44, 'still_referenced'],
    [45, 'online_export_not_found'],
    [46, 'online_export_unavailable'],
    [47, 'online_export_already_running'],
    [48, 'online_export_scope_unavailable'],
    [49, 'backup_already_running'],
    [50, 'backup_unavailable'],
    [51, 'migration_restart_required'],
    [52, 'migration_state_changed'],
    [53, 'migration_residual_lag'],
    [54, 'replication_destination_bound'],
    [55, 'replication_destination_quarantined'],
    [56, 'pending_creation_barrier'],
    [57, 'index_drain_in_progress'],
    [58, 'server_shutting_down'],
    [59, 'result_too_large'],
  ] as const)('maps code %i to %s', (code, label) => {
    expect(WIRE_FAULT_CODE_LABELS[code]).toBe(label);
    expect(wireFaultLabelFromCode(code)).toBe(label);
    expect(wireFaultLabel({ code })).toBe(label);
    expect(wireFaultCodeFromLabel(label)).toBe(code);
  });

  it('maps legacy input aliases to their canonical labels', () => {
    expect(WIRE_FAULT_CODE_INPUT_ALIASES).toEqual({ already_exists: 'exists' });
    expect(wireFaultCodeFromLabel('already_exists')).toBe(43);
    expect(wireFaultCodeFromLabel('exists')).toBe(43);
    expect(wireFaultLabelFromCode(43)).toBe('exists');
    expect(wireFaultCodeFromLabel('unknown_code')).toBeUndefined();
  });

  it('covers text and client actions for every fault code', () => {
    for (const label of WIRE_FAULT_CODE_LABELS) {
      expect(typeof FAULT_CODE_TEXT[label]).toBe('string');
    }
    expect(Object.keys(FAULT_CODE_CLIENT_ACTION).sort()).toEqual(
      WIRE_FAULT_CODE_LABELS.slice(38).sort(),
    );
    expect(faultCodeClientAction('cursor_not_found')).toBe('discard_handle');
    expect(faultCodeClientAction('cursor_expired')).toBeUndefined();
    expect(FAULT_CODE_TEXT['cursor_not_found']).toBe('Cursor not found');
    expect(FAULT_CODE_TEXT['exists']).toBe('Already exists');
    expect(FAULT_CODE_TEXT['result_too_large']).toBe('Result too large');
  });
});
