/**
 * Hostile-input tests for `platform/node.ts` `NodeIpcSocket` (task #2148):
 * reassembly of `[u32_be length][payload]` records over a hostile BYTE
 * STREAM. The IPC class has NO framed producer of its own — `send` is a
 * passthrough write (`node.ts:207-209`) — so every seed here is the exact
 * `[u32_be len][payload]` output of the existing framing producer
 * `WsFramer.send`, fed to the IPC reader as raw stream bytes. All fake
 * `'data'` arrivals are Buffers (split slices included) because the
 * production reader calls `readUInt32BE` (`node.ts:196`).
 */

import { EventEmitter } from 'node:events';
import type { Socket as NetSocket } from 'node:net';
import { afterEach, describe, it, expect, vi } from 'vitest';
import { NodeIpcSocket } from '../../node.js';
import { WsFramer } from '../../../core/protocol/framing.js';
import type { Socket } from '../../../core/support/platform.js';
import {
  XorShift128,
  diag,
  hexDump,
  randomInputs,
  timed,
  type MutCase,
} from '../../../core/support/__tests__/hostile/prng.js';

class FakeNetSocket extends EventEmitter {
  written: Buffer[] = [];
  destroyed = false;
  write(data: Uint8Array): boolean {
    this.written.push(Buffer.from(data));
    return true;
  }
  end(): void {
    this.emit('close');
  }
}

/** Fake WS socket capturing what the `WsFramer.send` producer writes. */
class FakeWsSocket implements Socket {
  sent: Uint8Array[] = [];
  send(data: Uint8Array): void {
    this.sent.push(data);
  }
  onMessage(_h: (data: Uint8Array) => void): void {}
  onClose(_h: (err?: Error) => void): void {}
  close(): Promise<void> {
    return Promise.resolve();
  }
}

function connect(): { net: FakeNetSocket; ipc: NodeIpcSocket; got: Uint8Array[] } {
  const net = new FakeNetSocket();
  const ipc = new NodeIpcSocket(net as unknown as NetSocket);
  const got: Uint8Array[] = [];
  ipc.onMessage((f) => got.push(f));
  return { net, ipc, got };
}

/** Producer seed: the exact `WsFramer.send` output for a PRNG payload. */
function wsSendSeed(rng: XorShift128): Buffer {
  const s = new FakeWsSocket();
  new WsFramer(s).send(rng.bytes(16 + rng.below(32)));
  return Buffer.from(s.sent[0]);
}

const RNG = new XorShift128(0x0def_c0de, 0x243f_6a88, 0xb7e1_5162, 0x7f4a_7c15);
const SEEDS: Buffer[] = [wsSendSeed(RNG), wsSendSeed(RNG), wsSendSeed(RNG)];
const SEED = SEEDS[0];

/** Rewrite the REAL 4-byte u32 prefix of a producer frame to `value`. */
function rewritePrefix(frame: Buffer, value: number): Buffer {
  const b = Buffer.from(frame);
  b.writeUInt32BE(value >>> 0, 0);
  return b;
}

afterEach(() => {
  vi.restoreAllMocks();
});

// ── properties ──────────────────────────────────────────────────────────────

describe('NodeIpcSocket hostile byte stream', () => {
  it('every split point of every producer framed seed: fragmented equals contiguous arrival', () => {
    for (let i = 0; i < SEEDS.length; i++) {
      const seed = SEEDS[i];
      const a = connect();
      a.net.emit('data', seed); // contiguous arrival of the accepted seed
      expect(a.got.length, `seed${i} contiguous seed=${hexDump(seed)}`).toBeGreaterThanOrEqual(1);
      for (let k = 0; k <= seed.length; k++) {
        const b = connect();
        b.net.emit('data', Buffer.from(seed.subarray(0, k)));
        b.net.emit('data', Buffer.from(seed.subarray(k)));
        const c: MutCase = {
          label: `split@${k}`,
          bytes: seed,
          offset: k,
          byte: seed[Math.min(k, seed.length - 1)],
        };
        const msg = `seed${i} ${diag(c, 'fragmented != contiguous')}`;
        expect(b.got.length, msg).toBe(a.got.length);
        expect(Array.from(b.got[0] ?? []), msg).toEqual(Array.from(a.got[0] ?? []));
      }
    }
  }, 2000);

  it('1-byte arrivals of the producer-framed seed copy a LINEAR number of bytes', () => {
    // Suspected defect oracle (kept red, see report): Buffer.concat
    // re-copies the whole buffered prefix on every partial arrival
    // (node.ts:173-175). Bound: copied <= 8 * n where n = seed length.
    const c: MutCase = { label: 'concat-copy-1byte-arrivals', bytes: SEED, offset: 0, byte: SEED[0] };
    let copied = 0;
    const original = Buffer.concat.bind(Buffer);
    vi.spyOn(Buffer, 'concat').mockImplementation(((list, total) => {
      for (const b of list) copied += b.length;
      return original(list, total);
    }) as typeof Buffer.concat);
    const { net, got } = connect();
    for (let i = 0; i < SEED.length; i++) {
      net.emit('data', Buffer.from(SEED.subarray(i, i + 1)));
    }
    expect(got.length, diag(c, `delivered ${got.length} frames`)).toBe(1);
    expect(Array.from(got[0]), diag(c, `frame=${hexDump(got[0])}`)).toEqual(Array.from(SEED));
    const n = SEED.length;
    expect(copied, diag(c, `copied=${copied}, linear bound 8*n=${8 * n} (n=${n})`))
      .toBeLessThanOrEqual(8 * n);
  }, 2000);

  it('producer prefix rewritten to 2^32-1 stays PENDING with bounded growth (no refusal)', () => {
    // ACCURATE EXPECTATION: node.ts:193-202 documents NO maximum length cap;
    // an incomplete oversized prefix is PENDING input and the reader keeps
    // buffering whatever actually arrives. This test does NOT claim refusal —
    // no cap exists (suspected defect, see report). Growth is sampled after
    // EVERY arrival; NOTE: before/after samples cannot prove a transient
    // allocation never occurred between samples.
    const c: MutCase = {
      label: 'prefix-rewritten-u32max-pending',
      bytes: rewritePrefix(SEED, 0xffffffff),
      offset: 0,
      byte: 0xff,
    };
    const { net, got } = connect();
    // Baseline is captured BEFORE the initial 4-byte prefix arrives, so the
    // prefix buffering itself is included in the growth measurement.
    const base = process.memoryUsage();
    net.emit('data', rewritePrefix(SEED, 0xffffffff).subarray(0, 4));
    expect(got.length, diag(c, 'delivered without the declared body')).toBe(0);
    let maxHeapGrowth = 0;
    let maxAbGrowth = 0;
    const sample = () => {
      const m = process.memoryUsage();
      maxHeapGrowth = Math.max(maxHeapGrowth, m.heapUsed - base.heapUsed);
      maxAbGrowth = Math.max(maxAbGrowth, m.arrayBuffers - base.arrayBuffers);
    };
    sample(); // immediately after the initial prefix
    for (let i = 0; i < 2000; i++) {
      net.emit('data', Buffer.alloc(8));
      sample(); // immediately after EACH subsequent arrival
    }
    expect(got.length, diag(c, 'oversized prefix completed a frame')).toBe(0);
    // Only 16 KiB were supplied: max observed growth must stay far below the
    // declared 2^32-1 (small constant bound, stated here: 1 MiB).
    expect(maxHeapGrowth, diag(c, `max heapUsed growth ${maxHeapGrowth}`)).toBeLessThan(1024 * 1024);
    expect(maxAbGrowth, diag(c, `max arrayBuffers growth ${maxAbGrowth}`)).toBeLessThan(1024 * 1024);
  }, 2000);

  it('pseudo-random byte streams: no throw, frames always complete', () => {
    const cases = randomInputs(RNG, 200, 256);
    const { net, got } = connect();
    for (const c of cases) {
      const before = got.length;
      timed(c, (bytes) => {
        net.emit('data', Buffer.from(bytes));
        return 'ok';
      });
      for (const f of got.slice(before)) {
        expect(f.length, diag(c, `short frame ${hexDump(f)}`)).toBeGreaterThanOrEqual(4);
        const declared = Buffer.from(f).readUInt32BE(0);
        expect(f.length, diag(c, `declared=${declared} actual=${f.length} frame=${hexDump(f)}`))
          .toBe(4 + declared);
      }
    }
  }, 2000);
});

