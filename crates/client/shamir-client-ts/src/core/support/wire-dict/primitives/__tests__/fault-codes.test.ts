import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import {
  MAX_WIRE_FAULT_CODE,
  WIRE_FAULT_CODE_LABELS,
  wireFaultLabel,
  wireFaultLabelFromCode,
} from '../fault-codes.js';

describe('shared WireFaultCode label table (0..=37)', () => {
  it('matches the Rust WireFaultCode::label table', () => {
    const rustSource = readFileSync(new URL(
      '../../../../../../../../query/shamir-query-types/src/wire/scalars/wire_fault.rs',
      import.meta.url,
    ), 'utf8');
    const rustLabels = Array.from(
      rustSource.matchAll(/Self::\w+\s*=>\s*"([a-z0-9_]+)"/g),
      (match) => match[1]!,
    );
    expect(rustLabels).toHaveLength(38);
    expect(rustLabels).toEqual(WIRE_FAULT_CODE_LABELS);
    expect(WIRE_FAULT_CODE_LABELS.slice(34)).toEqual([
      'cursor_expired',
      'cursor_limit_exceeded',
      'cursor_page_too_large',
      'cursor_temporal_not_supported',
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
    expect(MAX_WIRE_FAULT_CODE).toBe(37);
    expect(wireFaultLabel({ code: 34 })).toBe('cursor_expired');
    expect(wireFaultLabel({ code: 37 })).toBe('cursor_temporal_not_supported');
    expect(wireFaultLabel({ code: 38 })).toBeUndefined();
    expect(wireFaultLabel('cursor_expired')).toBeUndefined();
    expect(wireFaultLabel(null)).toBeUndefined();
    expect(wireFaultLabel({ code: 1.5 })).toBeUndefined();
    expect(wireFaultLabelFromCode(37)).toBe('cursor_temporal_not_supported');
    expect(wireFaultLabelFromCode(38)).toBeUndefined();
  });
});
