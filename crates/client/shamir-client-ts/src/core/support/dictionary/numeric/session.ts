/**
 * The client's numeric seam around one request: learn the dictionaries its
 * field names need (ops 60/61) before lowering, and name the reply after.
 *
 * PLATFORM-AGNOSTIC.
 */

import { lowerDbRequest } from '../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import type { BridgeDictionary } from '../../wire-dict/adapters/impl/c4d/bridge/lower-schema.js';
import type { DictionaryCache } from '../dictionary-cache.js';
import { dbFaultDetail, ShamirDbError } from '../../errors.js';
import type { DictionaryTransport } from '../dictionary-execute.js';
import { ReplyNamer } from './name-reply.js';
import { planBatch, planRead, type AliasPlan, type BatchPlan } from './request-plan.js';

type Rec = Record<string, unknown>;
/** Repo -> spellings lowered as matching nothing. */
export type AbsentNames = ReadonlyMap<string, ReadonlySet<string>>;
type Send = (req: object, absent: AbsentNames) => Promise<Rec>;

/** A repo of one request and the spellings it still has to learn. */
type Pending = [repo: string, missing: string[]];

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** A lowering scope that only records which spellings were asked for. */
class CollectingScopes extends Map<string, BridgeDictionary> {
  readonly wanted = new Map<string, Set<string>>();

  override get(repo: string): BridgeDictionary {
    let scope = super.get(repo);
    if (scope === undefined) {
      const names = new Set<string>();
      const ids = new Map<string, bigint>();
      this.wanted.set(repo, names);
      scope = {
        repo: () => repo,
        incarnation: () => new Uint8Array(16),
        field: (name) => {
          names.add(name);
          if (!ids.has(name)) ids.set(name, BigInt(ids.size + 1));
          return ids.get(name);
        },
        touch: () => new Map(),
      };
      this.set(repo, scope);
    }
    return scope;
  }
}

/** Single-repo reads fenced by that repo's scope table. */
function isFenced(op: unknown): boolean {
  return op === 'create_cursor' || op === 'get_record';
}

/** The one repo of a fenced request. */
function fencedRepo(req: Rec): string | undefined {
  if (req['op'] === 'get_record') return String(req['repo']);
  return req['op'] === 'create_cursor' && isRec(req['query']) ? planRead(req['query']).repo : undefined;
}

/** Repos of the `SELECT *` history reads of a plan, at any depth. */
function historyRepos(plan: BatchPlan): string[] {
  return [...plan.values()].flatMap((alias) => [
    ...(isHistory(alias) ? [alias.repo] : []),
    ...(alias.body ? historyRepos(alias.body) : []),
  ]);
}

function isHistory(plan: AliasPlan): boolean {
  const temporal = plan.request['temporal'];
  return plan.op === 'from' && plan.labels === undefined && isRec(temporal) && temporal['kind'] === 'history';
}

function readsOnly(plan: BatchPlan): boolean {
  return [...plan.values()].every((alias) =>
    alias.op === 'from' || alias.op === 'subscribe' || (alias.body !== undefined && readsOnly(alias.body)));
}

/** The repos whose dictionary the batch's own DDL retires or replaces. */
function retiredRepos(db: string, plan: BatchPlan): [db: string, repo?: string][] {
  return [...plan.values()].flatMap((alias): [string, string?][] => {
    const name = alias.request[alias.op];
    const to = alias.request['to'];
    const own = alias.body ? retiredRepos(db, alias.body) : [];
    if (typeof name !== 'string') return own;
    switch (alias.op) {
      case 'create_db':
      case 'drop_db':
        return [[name]];
      case 'rename_db':
        return typeof to === 'string' ? [[name], [to]] : [[name]];
      case 'create_repo':
      case 'drop_repo':
        return [[db, name]];
      case 'rename_repo':
        return typeof to === 'string' ? [[db, name], [db, to]] : [[db, name]];
      default:
        return own;
    }
  });
}

/** A host transport may throw its own `ShamirDbError` (the Node package): same name, string `code`. */
function codeOf(error: unknown): string | undefined {
  if (error instanceof ShamirDbError) return error.code;
  const shaped = error as { name?: unknown; code?: unknown } | null | undefined;
  return shaped?.name === 'ShamirDbError' && typeof shaped.code === 'string' ? shaped.code : undefined;
}

/** Repo -> spellings the request lowers through that repo's dictionary. */
export function wantedNames(req: object): ReadonlyMap<string, ReadonlySet<string>> {
  const scopes = new CollectingScopes();
  try {
    lowerDbRequest(req as { op: string }, { dictionary: scopes.get('main'), dictionaries: scopes });
  } catch {
    // The real lowering raises the same refusal.
  }
  return scopes.wanted;
}

export class NumericSession {
  /** Database and read plan of every open cursor, by cursor id. */
  private readonly cursors = new Map<string, { db: string; plan: AliasPlan }>();
  /** Tail of the dictionary work of each (database, repo): one at a time. */
  private readonly flights = new Map<string, Promise<void>>();

  constructor(
    private readonly cache: DictionaryCache,
    private readonly transport: DictionaryTransport,
  ) {}

  private serial<T>(db: string, repo: string, work: () => Promise<T>): Promise<T> {
    const key = `${db}\0${repo}`;
    const result = (this.flights.get(key) ?? Promise.resolve()).then(work);
    const tail: Promise<void> = result.then(() => {}, () => {}).then(() => {
      if (this.flights.get(key) === tail) this.flights.delete(key);
    });
    this.flights.set(key, tail);
    return result;
  }

  private async dump(db: string, repo: string): Promise<void> {
    this.cache.applySnapshots([await this.control(() => this.transport.dump(db, repo))]);
  }

  /** A namer of `db` whose refreshes queue with this session's dictionary work. */
  namer(db: string): ReplyNamer {
    return new ReplyNamer(db, this.cache, (repo) => this.serial(db, repo, () => this.dump(db, repo)));
  }

  /** The control ops are the client's own: their refusal means the caller has no access to the names. */
  private async control<T>(op: () => Promise<T>): Promise<T> {
    try {
      return await op();
    } catch (error) {
      if (codeOf(error) !== 'permission_denied') throw error;
      throw new ShamirDbError('access_denied', dbFaultDetail('access_denied'));
    }
  }

  /** Repo -> every spelling this request needs (possibly none). */
  private wanted(req: Rec): Map<string, ReadonlySet<string>> {
    const op = req['op'];
    if (typeof req['db'] !== 'string' || (op !== 'execute' && op !== 'tx_execute' && !isFenced(op))) {
      return new Map();
    }
    const wanted = new Map<string, ReadonlySet<string>>(op === 'get_record' ? [] : wantedNames(req));
    // A fenced read needs the scope of its one repo even without field names.
    const fenced = fencedRepo(req);
    if (fenced !== undefined && !wanted.has(fenced)) wanted.set(fenced, new Set());
    // The server attaches history metadata only under registered ids (§14).
    for (const repo of historyRepos(planBatch(req['batch']))) {
      wanted.set(repo, new Set([...(wanted.get(repo) ?? []), '_version', '_ts']));
    }
    return wanted;
  }

  /** Repos to dump or touch before this request can be lowered. */
  private pending(req: Rec): Pending[] {
    const db = req['db'] as string;
    const fenced = fencedRepo(req);
    const out: Pending[] = [];
    for (const [repo, names] of this.wanted(req)) {
      if (names.size === 0 && repo !== fenced) continue;
      const map = this.cache.fieldMap(db, repo);
      const missing = [...names].filter((name) => map?.getId(name) === undefined).sort();
      if (this.cache.incarnationOf(db, repo) === undefined || missing.length > 0) out.push([repo, missing]);
    }
    return out;
  }

  /** Resolves to the spellings a read-only request has to treat as absent. */
  private async learn(db: string, pending: Pending[], plan: BatchPlan): Promise<AbsentNames> {
    const absent = new Map<string, ReadonlySet<string>>();
    const created = new Set(
      [...plan.values()].filter((alias) => alias.op === 'create_repo').map((alias) => alias.request['create_repo']),
    );
    for (const [repo, names] of pending) {
      await this.serial(db, repo, async () => {
        if (this.cache.incarnationOf(db, repo) === undefined) {
          try {
            await this.dump(db, repo);
          } catch (error) {
            if (!created.has(repo) || codeOf(error) === 'access_denied') throw error;
            throw new ShamirDbError('invalid_request', `repository "${repo}" is created by this batch, `
              + 'so its field names cannot be lowered yet: create it in an earlier batch');
          }
        }
        const incarnation = this.cache.incarnationOf(db, repo);
        const missing = names.filter((name) => this.cache.fieldMap(db, repo)?.getId(name) === undefined);
        if (incarnation === undefined || missing.length === 0) return;
        let ids: bigint[];
        try {
          ids = await this.control(() => this.transport.touch(db, repo, missing, incarnation));
        } catch (error) {
          // Registering needs Write; a read of a never-written field only has
          // to match nothing, as it does on the server.
          if (codeOf(error) !== 'access_denied' || !readsOnly(plan)) throw error;
          absent.set(repo, new Set(missing));
          return;
        }
        // Re-read: the map may have been replaced during the await.
        const map = this.cache.fieldMap(db, repo);
        missing.forEach((name, i) => map?.insertEntry(name, ids[i] as bigint));
      });
    }
    return absent;
  }

  /**
   * Stays synchronous up to `send` when nothing has to be learned. A request
   * refused for a stale dictionary is re-lowered and sent once more.
   */
  send(req: object, send: Send): Promise<Rec> {
    return this.attempt(req as Rec, send).catch(async (error: unknown) => {
      if (!(await this.stale(req as Rec, error))) throw error;
      return this.attempt(req as Rec, send);
    });
  }

  /**
   * Only refusals made before execution qualify: `dictionary_mismatch`, and a
   * fenced read's scope fence (`invalid_request`) once a dump shows a new Inc.
   */
  private async stale(req: Rec, error: unknown): Promise<boolean> {
    const code = codeOf(error);
    const fence = code === 'invalid_request' && isFenced(req['op']);
    if (code !== 'dictionary_mismatch' && !fence) return false;
    const db = req['db'] as string;
    let moved = false;
    for (const repo of this.wanted(req).keys()) {
      const before = this.cache.incarnationOf(db, repo);
      if (before === undefined) continue;
      if (fence) {
        // A failed dump leaves the Inc as it was: the refusal is returned.
        await this.serial(db, repo, () => this.dump(db, repo)).catch(() => {});
        const after = this.cache.incarnationOf(db, repo);
        moved ||= after !== undefined && after.some((byte, i) => byte !== before[i]);
      } else {
        this.cache.forget(db, repo);
        moved = true;
      }
    }
    return moved;
  }

  private attempt(record: Rec, send: Send): Promise<Rec> {
    let db = record['db'] as string;
    let pending: Pending[];
    let plan: BatchPlan | undefined;
    let cursor: AliasPlan | undefined;
    let point: AliasPlan | undefined;
    let retired: [string, string?][] = [];
    try {
      if (record['op'] === 'execute' || record['op'] === 'tx_execute') {
        plan = planBatch(record['batch']);
        retired = retiredRepos(db, plan);
        // A repo this batch creates cannot own what is cached under its name.
        for (const alias of plan.values()) {
          const name = alias.request['create_repo'];
          if (typeof name === 'string') this.cache.forget(db, name);
        }
      } else if (record['op'] === 'create_cursor' && isRec(record['query'])) {
        cursor = planRead(record['query']);
      } else if (record['op'] === 'get_record') {
        point = { op: 'from', request: {}, repo: String(record['repo']) };
      } else if (record['op'] === 'fetch_next') {
        const open = this.cursors.get(String(record['cursor_id']));
        if (open !== undefined) ({ db, plan: cursor } = open);
      }
      pending = this.pending(record);
    } catch (err) {
      return Promise.reject(err);
    }
    if (record['op'] === 'cancel_cursor') this.cursors.delete(String(record['cursor_id']));
    const reply = pending.length === 0
      ? send(record, new Map())
      : this.learn(db, pending, plan ?? new Map()).then((absent) => send(record, absent));
    if (plan === undefined && cursor === undefined && point === undefined) return reply;
    const named = reply.then(async (response) => {
      const namer = this.namer(db);
      if (point !== undefined && response['kind'] === 'record') {
        response['record'] = await namer.record(point, response['record']);
      }
      if (plan !== undefined && isRec(response['response'])) {
        const batch = response['response'];
        await namer.batch(plan, batch['results']);
        const id = (record['batch'] as Rec)['id'];
        if (id !== undefined) batch['id'] = id;
      }
      if (cursor !== undefined && response['kind'] === 'cursor_page') {
        const page = response['page'];
        if (isRec(page)) await namer.result(cursor, page);
        const key = String(response['cursor_id']);
        if (response['has_more'] === false) this.cursors.delete(key);
        else this.cursors.set(key, { db, plan: cursor });
      }
      return response;
    });
    if (retired.length === 0) return named;
    // Whatever the outcome, the names of a dropped repo must not be reused.
    return named.finally(() => {
      for (const [database, repo] of retired) this.cache.forget(database, repo);
    });
  }
}
