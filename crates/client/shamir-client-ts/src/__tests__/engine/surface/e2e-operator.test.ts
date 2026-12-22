/**
 * The operator calls against a real server: status, point read, shape
 * statistics, cancellation, replication handshake, online backup, export.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import type { ShamirClient } from '../../../index.js';
import { Batch, Query, ShamirDbError, ddl, replHello, write } from '../../../index.js';
import {
  HOST,
  SERVER_AVAILABLE,
  connectAdmin,
  startServer,
  uniqueDbName,
  type ServerHandle,
} from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e operator calls', () => {
  let server: ServerHandle | null = null;
  let admin: ShamirClient;
  let other: ShamirClient;
  let db: string;
  let backupRoot: string | undefined;

  beforeAll(async () => {
    server = await startServer();
    admin = await connectAdmin(HOST, server.port);
    other = await connectAdmin(HOST, server.port);
    db = uniqueDbName('ops');
    await admin.execute('default', { id: 1, queries: { mk: ddl.createDb(db) } });
    await admin.execute(db, { id: 2, queries: { r: ddl.createRepo('main') } });
    await admin.execute(db, { id: 3, queries: { t: ddl.createTable('items', { repo: 'main' }) } });
    await admin.execute(db, Batch.create(4)
      .add('i', write.insert('items', [{ name: 'a' }, { name: 'b' }, { name: 'c' }]))
      .build());
  }, 60_000);

  afterAll(async () => {
    await admin?.close();
    await other?.close();
    await server?.stop();
    if (backupRoot !== undefined) fs.rmSync(backupRoot, { recursive: true, force: true });
  });

  it('operatorStatus describes the server and its repositories', async () => {
    const status = await admin.operatorStatus();
    expect(status.server_version.length).toBeGreaterThan(0);
    expect(status.repositories.some((repo) => repo.db === db && repo.repo === 'main')).toBe(true);
  });

  it('getRecord returns the row of an _id and refuses an unknown one', async () => {
    const read = await admin.execute(db, Batch.create(1).add('r', Query.from('items')).build());
    const row = read.results['r']!.records[0]!;
    expect(await admin.getRecord(db, 'main', 'items', row['_id'] as string)).toMatchObject({ name: row['name'] });
    await expect(admin.getRecord(db, 'main', 'items', new Uint8Array(16).fill(7)))
      .rejects.toMatchObject({ code: 'not_found' });
  });

  it('lists and resets the shape statistics of a repository', async () => {
    await admin.execute(db, Batch.create(1).add('r', Query.from('items')).build());
    const page = await admin.listShapeStats(db, { repo: 'main' });
    expect(page.rows.length).toBeGreaterThan(0);
    await admin.resetShapeStats(db, 'main');
    expect((await admin.listShapeStats(db, { repo: 'main' })).rows).toEqual([]);
  });

  it('lists no journal hold without followers and refuses an unknown id', async () => {
    expect(await admin.listJournalHolds(db, 'main')).toEqual([]);
    await expect(admin.cancelJournalHold(db, 'main', 'unknown')).rejects.toMatchObject({ code: 'not_found' });
  });

  it('cancellation of unknown work is already finished', async () => {
    expect(await admin.cancelRequest(db, 2n ** 62n)).toBe('already_finished');
    expect(await admin.cancelTx(db, 2n ** 62n)).toBe('already_finished');
    expect(await admin.cancelCursorAdmin(db, 2n ** 62n)).toBe('already_finished');
  });

  it('cancels an open transaction of another connection', async () => {
    const tx = await other.txBegin(db, 'main');
    expect(await admin.cancelTx(db, tx.tx_handle)).toBe('cancelled');
    await expect(other.txExecute(db, tx.tx_handle, Batch.create(1).add('r', Query.from('items')).build()))
      .rejects.toBeInstanceOf(ShamirDbError);
  });

  it('cancels the cursor of another connection, after a page size change', async () => {
    const cursor = other.streamCursor(db, Query.from('items').orderByAsc('name'), 1);
    expect((await cursor.next()).value).toMatchObject({ name: 'a' });
    expect((await cursor.setPageSize(1).next()).value).toMatchObject({ name: 'b' });
    expect(await admin.cancelCursorAdmin(db, cursor.cursorId!)).toBe('cancelled');
    await expect(cursor.next()).rejects.toBeInstanceOf(ShamirDbError);
  });

  it('answers a replication hello', async () => {
    const hello = await admin.repl(replHello('ts-e2e'));
    expect(hello.variant).toBe('hello');
  });

  it('runs an online backup to its end', async () => {
    backupRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-ts-backup-'));
    const started = await admin.startBackup(db, backupRoot);
    let status = await admin.backupStatus(db);
    for (let i = 0; status.running && i < 600; i += 1) {
      await new Promise((resolve) => setTimeout(resolve, 100));
      status = await admin.backupStatus(db);
    }
    expect(status.running).toBe(false);
    expect(status.backup_id).toBe(started.backup_id);
    expect(status.last_error ?? null).toBeNull();
    expect((await admin.cancelBackup(db)).cancelled).toBe(false);
  }, 90_000);

  it('export without a configured export root is refused, not lost', async () => {
    // One at a time: a rejection nobody awaits yet kills the worker.
    for (const call of [
      () => admin.startExport(db),
      () => admin.exportStatus(db),
      () => admin.cancelExport(db),
    ]) {
      await expect(call()).rejects.toMatchObject({ code: 'unsupported_operation' });
    }
  });
});
