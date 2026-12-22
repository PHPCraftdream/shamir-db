/**
 * Key login against a live server: enroll an Ed25519 key over a password
 * session, log in with it over TCP+TLS, native WebSocket and local IPC, and
 * send a request.
 *
 * Skipped when no release server binary exists
 * (`describe.skipIf(!SERVER_AVAILABLE)`).
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../index.js';
import { connectWithKey, connectLocalWithKey, reconnectLocal, Ed25519Keypair } from '../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  ADMIN_USER,
  ADMIN_PASSWORD,
  startMultiListenerServer,
  connectNativeAs,
} from '../e2e-harness.js';
import type { MultiServerHandle } from '../e2e-harness.js';
import { FailureRecorder, withFailureDiagnostics } from '../connection/support/failure-diagnostics.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e key login (requires release binary)', () => {
  let server: MultiServerHandle | null = null;
  let kid = '';
  let trustedPin = new Uint8Array(32);
  const key = Ed25519Keypair.generate();

  beforeAll(async () => {
    server = await startMultiListenerServer();
    const recorder = new FailureRecorder();
    recorder.mark('admin connect and key enrollment (tcp)');
    await withFailureDiagnostics(recorder, () => server!.logs(), async () => {
      const admin = await connectNativeAs(
        'tcp', HOST, server!.tcpPort, server!.caPem, ADMIN_USER, ADMIN_PASSWORD,
      );
      try {
        const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'ts e2e');
        const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
        const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
        kid = added.key.kid;
        trustedPin = new Uint8Array(admin.trustedPin());
      } finally {
        await admin.close();
      }
    });
  }, 60_000);

  afterAll(async () => {
    if (server) {
      try { await server.stop(); } catch { /* ok */ }
      server = null;
    }
  }, 15_000);

  async function serves(open: () => Promise<ShamirClient>): Promise<void> {
    const recorder = new FailureRecorder();
    recorder.mark('key login');
    await withFailureDiagnostics(recorder, () => server!.logs(), async () => {
      const client = await open();
      try {
        expect(client.sessionId().length).toBe(32);
        expect(await client.ping()).toBeDefined();
      } finally {
        await client.close();
      }
    });
  }

  const login = () => ({ username: ADMIN_USER, kid, credentialKey: key, trustedPin });

  it('over TCP+TLS', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.tcpPort,
      transport: 'tcp',
      tls: { ca: server!.caPem },
    }));
  }, 30_000);

  it('over native WebSocket, signed for localhost on a 127.0.0.1 listener', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.wsNativePort,
      transport: 'ws-native',
      tls: { ca: server!.caPem },
      canonicalAuthority: `localhost:${server!.wsNativePort}`,
    }));
  }, 30_000);

  it('over local IPC, and the session reconnects', async () => {
    const addr = server!.ipcAddr;
    await serves(async () => {
      const first = await connectLocalWithKey({ ...login(), addr });
      const state = first.reconnectState();
      await first.ping();
      return reconnectLocal({ addr, ...state });
    });
  }, 30_000);
});
