import { describe, it, expect } from 'vitest';

import { ApplicationMigrationClient } from '../client.js';
import { MigrationError } from '../error.js';
import { ApplicationMigrationSet } from '../../canonical/set.js';
import { schemaMigration, migrationDdl } from '../../model/index.js';

// Node-binding look-alike: same stable shape, DIFFERENT prototype (never
// `instanceof` the TS `ShamirDbError` of `support/errors.js`).
class NodeShamirDbError {
  name = 'ShamirDbError';
  constructor(
    readonly code: string,
    readonly detail?: string,
  ) {}
}

const IDENTITY = '2222222222222222';
const M1 = 'node-err-class-mig';
const STATUS_ALIAS = 'application_schema_status';
const APPLY_ALIAS = 'apply_application_schema_migration';

function emptyJournal(): Record<string, unknown> {
  return {
    protocol_version: 1,
    target: { database_identity: IDENTITY },
    last_applied_ordinal: 0,
    checksum_validation: 'valid',
    fence_generation: 0,
  };
}

type Behavior = (
  alias: string,
) => { ok: true; record: unknown } | { ok: false; error: unknown };

function transport(behavior: Behavior): {
  execute(
    db: string,
    batch: object,
  ): Promise<{
    id: number;
    results: Record<string, { records: Array<Record<string, never>> }>;
    execution_plan: string[][];
    execution_time_us: number;
  }>;
  readonly seenAliases: string[];
} {
  const seenAliases: string[] = [];
  return {
    seenAliases,
    async execute(_db: string, batch: object) {
      const queries = (
        batch as { queries?: Record<string, unknown> } | undefined
      )?.queries;
      const aliases = Object.keys(queries ?? {});
      seenAliases.push(...aliases);
      for (const alias of aliases) {
        const outcome = behavior(alias);
        if (!outcome.ok) throw outcome.error;
        return {
          id: 1,
          results: {
            [alias]: { records: [outcome.record as Record<string, never>] },
          },
          execution_plan: [],
          execution_time_us: 0,
        };
      }
      throw new Error('scripted transport received no known alias');
    },
  };
}

function makeSet(): ApplicationMigrationSet {
  return new ApplicationMigrationSet([
    schemaMigration(M1, 1n, 'create goods table', [
      migrationDdl.createTable('node_err_goods'),
    ]),
  ]);
}

async function applyError(
  behavior: Behavior,
): Promise<MigrationError | undefined> {
  const migrations = new ApplicationMigrationClient(
    transport(behavior),
    { database_identity: IDENTITY },
    makeSet(),
  );
  try {
    await migrations.applyNext('db');
  } catch (error) {
    return error as MigrationError;
  }
  return undefined;
}

async function statusError(
  behavior: Behavior,
): Promise<MigrationError | undefined> {
  const migrations = new ApplicationMigrationClient(
    transport(behavior),
    { database_identity: IDENTITY },
    makeSet(),
  );
  try {
    await migrations.status('db');
  } catch (error) {
    return error as MigrationError;
  }
  return undefined;
}

describe('definitive server rejection across ShamirDbError runtimes', () => {
  it('applyDefiniteNodeClassCodeIsTypedNotUnknown', async () => {
    const seenAliases: string[] = [];
    const caught = await applyError((alias) => {
      seenAliases.push(alias);
      return alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'schema_migration_predecessor_mismatch',
              'predecessor does not match the journal head',
            ),
          }
        : { ok: true, record: emptyJournal() };
    });
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_predecessor_mismatch');
    expect(caught?.serverCode).toBe('schema_migration_predecessor_mismatch');
    expect(caught?.retryable).toBe(false);
    expect(caught?.attempt).toBeUndefined();
    expect(seenAliases).toEqual([STATUS_ALIAS, APPLY_ALIAS]);
  }, 120000);

  it('readNodeClassCodeIsTyped', async () => {
    const caught = await statusError(() => ({
      ok: false,
      error: new NodeShamirDbError(
        'schema_migration_durability_unavailable',
        'journal is unreadable',
      ),
    }));
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_durability_unavailable');
  }, 120000);

  it('uncertainCodesAndNonCarriersStayUnknownOutcome', async () => {
    for (const failure of [
      new NodeShamirDbError('timeout', 'deferred'),
      new NodeShamirDbError('limits'),
      new NodeShamirDbError('result_too_large'),
      new Error('connection reset'),
      { name: 'NotShamirDbError', code: 'schema_migration_gap', detail: 'x' },
      'schema_migration_gap',
      null,
    ]) {
      const caught = await applyError((alias) =>
        alias === APPLY_ALIAS
          ? { ok: false, error: failure }
          : { ok: true, record: emptyJournal() },
      );
      expect(caught, String(failure)).toBeInstanceOf(MigrationError);
      expect((caught as MigrationError).code).toBe('unknown_outcome');
      expect((caught as MigrationError).attempt?.migrationId).toBe(M1);
    }
  }, 120000);

  it('malformedApplyRepliesAfterSendStayUnknownOutcomeWithAttempt', async () => {
    // A nil reply record and a record without a `kind` field are both
    // malformed protocol replies AFTER the send — the apply may already
    // have taken effect, so both must surface `unknown_outcome` carrying
    // the exact frozen attempt token, never a shape error without one.
    for (const [label, record] of [
      ['nil', null],
      [
        'kind-less',
        { migration_id: M1, status: 'applied' } as Record<string, unknown>,
      ],
    ] as const) {
      const caught = await applyError((alias) =>
        alias === APPLY_ALIAS
          ? { ok: true, record }
          : { ok: true, record: emptyJournal() },
      );
      expect(caught, label).toBeInstanceOf(MigrationError);
      expect((caught as MigrationError).code).toBe('unknown_outcome');
      expect((caught as MigrationError).attempt?.migrationId).toBe(M1);
      expect((caught as MigrationError).attempt?.ordinal).toBe(1n);
      expect((caught as MigrationError).attempt?.databaseIdentity).toBe(
        IDENTITY,
      );
      expect((caught as MigrationError).attempt?.checksum).toMatch(
        /^[0-9a-f]{64}$/,
      );
    }
  }, 120000);

  it('protocolViolationAfterSendIsUnknownOutcomeNotServer', async () => {
    // A coded `protocol_violation` ShamirDbError after the apply send is a
    // malformed peer reply, not a definitive rejection: the apply may have
    // taken effect, so it must follow the unknown-outcome path with the
    // attempt token — never the `server` fallback.
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'protocol_violation',
              'outer frame was not an envelope map',
            ),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('unknown_outcome');
    expect(caught?.attempt?.migrationId).toBe(M1);
    expect(caught?.attempt?.databaseIdentity).toBe(IDENTITY);
  }, 120000);

  it('genuineCodedRejectionStillMapsToServerUnchanged', async () => {
    // The unknown-outcome widening must not swallow a genuine coded
    // rejection: an unrecognized non-definitive carrier code still falls
    // back to `server` with the original code preserved verbatim.
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError('some_future_code', 'refused'),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('server');
    expect(caught?.serverCode).toBe('some_future_code');
    expect(caught?.message).toBe('refused');
  }, 120000);

  it('missingDetailCarrierStillDefiniteWithSafeFallback', async () => {
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: { name: 'ShamirDbError', code: 'schema_migration_gap' },
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_gap');
    expect(caught?.message).not.toContain('undefined');
  }, 120000);

  it('unsupportedServerMatchesExactDetailOnly', async () => {
    const unsupported = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'invalid_request',
              'Unknown operation type',
            ),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(unsupported?.code).toBe('unsupported_server');
    expect(unsupported?.serverCode).toBe('invalid_request');

    const other = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError('invalid_request', 'bad payload'),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(other?.code).toBe('server');
    expect(other?.serverCode).toBe('invalid_request');
  }, 120000);
});
