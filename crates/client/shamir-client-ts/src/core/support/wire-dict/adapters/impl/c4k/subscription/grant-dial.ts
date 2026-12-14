/**
 * The numeric dial bridge (task #470): request-scoped grant expectations
 * and the numeric reply pipeline shared by the public TypeScript clients.
 *
 * Request side — `deriveGrantExpectations` captures, BEFORE the send, the
 * returned top-level Subscribe/Unsubscribe aliases with their sources
 * count / original unsigned id; `numericRequestForm` rewrites each
 * `queries` entry into the C4m `QueryEntry` named form: the op moves
 * under the entry's `op` field tagged with the `variant` discriminator
 * resolved by the Rust `BatchOp` rule (exactly one discriminator key;
 * `update` together with `set` is `Update`; none or two competing keys
 * stay UNTAGGED so the adapter's own typed error surfaces), the entry
 * metadata (`return_result`,
 * `after`, `when`, `abort_on_skip`) stays at the entry level where the
 * `QueryEntry` adapter reads it, and the named-only `interner_epochs`
 * ambient-interning hint is dropped (the numeric dial sends no ambient
 * interning state; the server answers with the full delta). TableRef
 * positions are rewritten from the builders' serde form (`string` /
 * `[repo, table]`) into the numeric adapter's `{ repo, table }` object
 * form. DOCUMENTED LIMIT: write-op ROW VALUES keep the shared
 * `QueryValue` named forms (scalars, arrays, `{ entries }` map trees) —
 * a plain JS object row is refused by the QueryValue adapter with its
 * typed error, never silently converted. WHAT THE DIAL ENCODES TODAY:
 * table refs, subscribe sources, `{ entries }` value trees, clause-free
 * reads and every op whose members already have adapter named forms;
 * serde-form filters, select items and other enum-valued builder
 * members need the builder-to-adapter bridge and are refused with the
 * adapters' typed errors, never a named fallback. A request
 * the numeric adapters cannot encode surfaces as the adapters' typed
 * error — never a silent named fallback.
 *
 * Reply side — `numericDbReply` validates the COMPLETE `res` body: a
 * named reply to a numeric request is refused (fail-closed, so a
 * default-off server's legacy named grant is never negotiated); a
 * numeric batch root with expectations has every designated value slot
 * checked by the strict grant slot reader BEFORE any JS normalization,
 * and only CHECKED grants are projected into the legacy named
 * `QueryResult.value` shape at their designated alias (the exact
 * unsigned ids travel out of band on the response object via
 * `takeCheckedGrants` — never through a lossy projection). Ordinary
 * aliases keep the generic decode untouched; a lookalike at a
 * non-designated alias stays data.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { type CheckedGrant, type GrantExpectation } from './grant-slot.js';
import { looksLikeNumericRoot } from './push.js';
import { normalizeSubId, type SubId } from './ids.js';
import { decodeDbResponse } from '../../../../root/response.js';
import { bindBatchGrantSlots, clearBatchGrantSlots } from '../../c4l/batch-response.js';

/** Out-of-band checked-grant key attached to a numeric batch response. */
const CHECKED_GRANTS: unique symbol = Symbol('shamir.checkedGrants');

const BATCH_METADATA_KEYS: ReadonlySet<string> = new Set([
  'return_result', 'after', 'when', 'abort_on_skip',
]);

/**
 * The BatchOp discriminator keys, mirroring the Rust `op_kind!` table in
 * `crates/query/shamir-query-types/src/ops/batch/ops/op_kind.rs` (the
 * wire name of each variant is its named-form discriminator key) and the
 * closed `VARIANTS` table of the C4m `BatchOp` adapter
 * (`adapters/c4m/batch-op.ts`). `application_schema` is listed because
 * Rust selects it too — the TS adapter then refuses its payload with its
 * own typed error (fail-closed, never a guess). A drift test in
 * `numeric-dial.test.ts` pins this table against BOTH sources.
 */
export const BATCH_OP_DISCRIMINATOR_KEYS: ReadonlySet<string> = new Set([
  'from', 'insert_into', 'update', 'set', 'delete_from',
  'create_db', 'drop_db', 'create_repo', 'drop_repo', 'rename_repo',
  'alter_repo', 'rename_db', 'create_table', 'drop_table', 'rename_table',
  'create_index', 'drop_index', 'rename_index',
  'set_buffer_config', 'get_buffer_config', 'alter_buffer_config',
  'list', 'start_migration', 'commit_migration', 'rollback_migration',
  'migration_status', 'create_user', 'drop_user', 'grant_role', 'revoke_role',
  'chmod', 'chown', 'chgrp', 'create_group', 'drop_group', 'rename_group',
  'add_group_member', 'remove_group_member', 'access_tree',
  'create_function', 'drop_function', 'rename_function', 'describe_function',
  'export_function', 'check_function', 'alter_function',
  'create_validator', 'drop_validator', 'rename_validator', 'bind_validator',
  'unbind_validator', 'list_validators', 'set_table_schema', 'add_schema_rule',
  'remove_schema_rule', 'get_table_schema', 'describe_table', 'describe_repo',
  'create_function_folder', 'rename_function_folder', 'interner_dump',
  'interner_touch', 'purge_history', 'set_retention', 'changes_since',
  'call', 'batch', 'for_each', 'subscribe', 'unsubscribe',
  'create_replication_profile', 'drop_replication_profile',
  'create_publication', 'drop_publication', 'create_subscription',
  'drop_subscription', 'alter_subscription', 'list_publications',
  'list_subscriptions', 'replication_status', 'application_schema',
  'start_backup', 'backup_status', 'cancel_backup', 'list_activity',
  'start_export', 'export_status', 'cancel_export', 'cancel_request',
  'cancel_tx', 'cancel_cursor_admin', 'list_shape_stats', 'reset_shape_stats',
]);

/**
 * The named wire form of a batch op is a FLAT map: the op's own fields
 * beside ONE discriminator key (Rust `BatchOp::deserialize`, batch_op.rs
 * 433-442). Exactly one discriminator key names the variant; `update`
 * together with `set` is `Update` (`set` is then a payload field, the
 * upsert being `set` WITHOUT `update`); none or two competing keys stay
 * UNTAGGED so the BatchOp adapter's own typed error surfaces — never a
 * guess, never a named fallback.
 */
function resolveBatchVariant(op: Record<string, unknown>): string | undefined {
  if (typeof op['variant'] === 'string') return undefined; // already tagged
  let variant: string | undefined;
  for (const key of Object.keys(op)) {
    if (!BATCH_OP_DISCRIMINATOR_KEYS.has(key)) continue;
    if (variant === undefined) {
      variant = key;
      continue;
    }
    if ((variant === 'update' && key === 'set') || (variant === 'set' && key === 'update')) {
      variant = 'update';
      continue;
    }
    return undefined; // ambiguous discriminators
  }
  return variant;
}

/**
 * TableRef named forms: the repository builders emit the serde form
 * (`TableRefWire` — a bare string for the default repo, or the
 * `[repo, table]` tuple, `core/builders/read/query.ts`), while the C4m
 * numeric `TableRef` adapter's named form is the `{ repo, table }`
 * object (the adapter then re-encodes the serde shape on the wire,
 * `adapters/impl/c4c2/table-ref.ts:105-118`). The dial rewrites the
 * builder form; anything else passes through so the adapter's own typed
 * error surfaces.
 */
function toNumericTableRef(value: unknown): unknown {
  if (typeof value === 'string') {
    return { repo: 'main', table: value };
  }
  if (
    Array.isArray(value) && value.length === 2 &&
    typeof value[0] === 'string' && typeof value[1] === 'string'
  ) {
    return { repo: value[0], table: value[1] };
  }
  return value;
}

/**
 * Rewrite the TableRef-carrying members of one tagged op into the
 * numeric adapter's `{ repo, table }` form: the table-position field of
 * the read/insert/update/delete variants, the upsert's `set` field (the
 * `update` variant's `set` is a QueryValue VALUE and stays untouched),
 * and every `table` member of the subscribe variant's sources.
 */
function rewriteTableRefs(op: Record<string, unknown>): void {
  const variant = op['variant'];
  if (typeof variant !== 'string') return;
  if (variant === 'set') {
    op['set'] = toNumericTableRef(op['set']);
    return;
  }
  if (variant === 'from' || variant === 'insert_into' || variant === 'update' || variant === 'delete_from') {
    op[variant] = toNumericTableRef(op[variant]);
    return;
  }
  if (variant === 'subscribe' && Array.isArray(op['subscribe'])) {
    // COPY, never mutate: the source objects are the caller's (the native
    // client passes a shallow-copied batch), so the rewrite maps onto new
    // source objects; non-object entries pass through unchanged.
    op['subscribe'] = (op['subscribe'] as unknown[]).map((source) => {
      if (source === null || typeof source !== 'object' || Array.isArray(source)) {
        return source;
      }
      return {
        ...(source as Record<string, unknown>),
        table: toNumericTableRef((source as Record<string, unknown>)['table']),
      };
    });
  }
}

/**
 * Capture the immutable per-rid grant expectation of a batch request:
 * ONLY returned top-level subscribe/unsubscribe aliases are designated —
 * a nested or ordinary alias with the same op shape inherits nothing.
 */
export function deriveGrantExpectations(batch: object): ReadonlyMap<string, GrantExpectation> {
  const out = new Map<string, GrantExpectation>();
  const queries = (batch as { queries?: unknown }).queries;
  if (queries === null || typeof queries !== 'object' || Array.isArray(queries)) return out;
  for (const [alias, entry] of Object.entries(queries as Record<string, unknown>)) {
    if (entry === null || typeof entry !== 'object' || Array.isArray(entry)) continue;
    const op = entry as Record<string, unknown>;
    const subscribe = op['subscribe'];
    if (Array.isArray(subscribe)) {
      out.set(alias, { type: 'subscribe', sourcesCount: subscribe.length });
      continue;
    }
    const unsubscribe = op['unsubscribe'];
    if (typeof unsubscribe === 'number' || typeof unsubscribe === 'bigint') {
      out.set(alias, { type: 'unsubscribe', subId: normalizeSubId(unsubscribe as SubId) });
    }
  }
  return out;
}

/**
 * Rewrite one batch-op entry (and its nested `batch`) into the C4m
 * `QueryEntry` named form: metadata keys stay at the entry level, the op
 * moves under `op` tagged with the `variant` discriminator the `BatchOp`
 * adapter's named form merges beside its payload.
 */
function tagQueryEntry(entry: Record<string, unknown>): Record<string, unknown> {
  const op = { ...entry };
  const metadata: Record<string, unknown> = {};
  for (const key of BATCH_METADATA_KEYS) {
    if (key in op) {
      metadata[key] = op[key];
      delete op[key];
    }
  }
  const variant = resolveBatchVariant(op);
  if (variant !== undefined) {
    op['variant'] = variant;
    rewriteTableRefs(op);
  }
  const nested = op['batch'];
  if (nested !== null && typeof nested === 'object' && !Array.isArray(nested)) {
    const nestedBatch = nested as Record<string, unknown>;
    const nestedQueries = nestedBatch['queries'];
    if (nestedQueries !== null && typeof nestedQueries === 'object' && !Array.isArray(nestedQueries)) {
      op['batch'] = {
        ...nestedBatch,
        queries: tagQueries(nestedQueries as Record<string, unknown>),
      };
    }
  }
  return { ...metadata, op };
}

function tagQueries(queries: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [alias, entry] of Object.entries(queries)) {
    if (entry === null || typeof entry !== 'object' || Array.isArray(entry)) {
      out[alias] = entry;
      continue;
    }
    out[alias] = tagQueryEntry(entry as Record<string, unknown>);
  }
  return out;
}

/**
 * The numeric-adapter request form of one DbRequest carrying `batch`:
 * every `queries` entry is rewritten into the C4m `QueryEntry` named
 * form (op under `op`, `variant` discriminator beside the payload), and
 * the named-only `interner_epochs` hint is dropped (the numeric dial
 * sends no ambient interning state). Non-batch requests pass through
 * unchanged.
 */
export function numericRequestForm<T extends object>(req: T): T {
  const rec = req as Record<string, unknown>;
  const batch = rec['batch'];
  if (batch === null || typeof batch !== 'object' || Array.isArray(batch)) return req;
  const body = batch as Record<string, unknown>;
  const queries = body['queries'];
  if (queries === null || typeof queries !== 'object' || Array.isArray(queries)) return req;
  const cleaned = { ...body };
  delete cleaned['interner_epochs'];
  return {
    ...rec,
    batch: { ...cleaned, queries: tagQueries(queries as Record<string, unknown>) },
  } as T;
}

/** The legacy named projection of one checked grant (in-memory only). */
function namedGrantValue(grant: CheckedGrant): Record<string, unknown> {
  if (grant.kind === 'unsubscribe') {
    return { unsubscribe_grant: true, sub_id: grant.subId };
  }
  const { sourcesCount, sub, error } = grant.grant;
  return {
    subscription_grant: true,
    sources_count: sourcesCount,
    ...(sub !== undefined ? { sub } : {}),
    ...(error !== undefined ? { error } : {}),
  };
}

/**
 * Project the hook-decoded checked grants into named `QueryResult` slots:
 * each designated alias's value (the raw `CheckedGrant` object the bound
 * c4l decode produced) is replaced by the legacy named grant shape in a
 * uniform QueryResult carrier, and the checked ids are attached out of
 * band on the BatchResponse object (they survive `execute`'s unwrap).
 */
function projectCheckedGrants(response: Record<string, unknown>, expectations: ReadonlyMap<string, GrantExpectation>): ReadonlyMap<string, CheckedGrant> {
  const checked = new Map<string, CheckedGrant>();
  if (response['kind'] !== 'batch' && response['kind'] !== 'tx_batch') return checked;
  const inner = response['response'];
  if (inner === null || typeof inner !== 'object' || Array.isArray(inner)) return checked;
  const batch = inner as Record<string, unknown>;
  const results = batch['results'];
  if (results === null || typeof results !== 'object' || Array.isArray(results)) return checked;
  const slots = results as Record<string, unknown>;
  for (const [alias, expectation] of expectations) {
    const decoded = slots[alias];
    if (decoded === undefined) continue;
    // The c4l decode put the CheckedGrant itself at the designated alias.
    const grant = decoded as CheckedGrant;
    checked.set(alias, grant);
    slots[alias] = { records: [], value: namedGrantValue(grant) };
  }
  attachChecked(batch, checked);
  return checked;
}

function attachChecked(target: object, checked: ReadonlyMap<string, CheckedGrant>): void {
  Object.defineProperty(target, CHECKED_GRANTS, {
    value: checked, enumerable: false, configurable: true, writable: true,
  });
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value) && !(value instanceof Uint8Array);
}

/**
 * Normalize one decoded numeric response body into the shape the
 * server's NAMED encoder produces: members whose Rust serde skips them
 * (`skip_serializing_if = "Option::is_none"` / `"TMap::is_empty"`) are
 * ABSENT on the named path, while the numeric struct readers synthesize
 * `null` for every absent Option member (`readStructPayload`) and the
 * BatchResponse adapter synthesizes empty `interner_delta` — the token
 * client's strict response validator (`token-response.ts` treats a
 * present null as malformed and denies any `interner_delta`). Null
 * members of each QueryResult and the two skipped BatchResponse members
 * are dropped; real payloads (record rows and their cells, projected
 * grant values) are untouched. A decoded explicit nil and a synthesized
 * absent member are indistinguishable in the numeric named form — the
 * adapter already lost that distinction, this only restates it.
 */
function normalizeNamedShape(response: Record<string, unknown>): Record<string, unknown> {
  if (response['kind'] !== 'batch' && response['kind'] !== 'tx_batch') return response;
  const inner = response['response'];
  if (!isPlainObject(inner)) return response;
  const batch = inner;
  const delta = batch['interner_delta'];
  if (isPlainObject(delta) && Object.keys(delta).length === 0) delete batch['interner_delta'];
  if (batch['transaction'] === null) delete batch['transaction'];
  const results = batch['results'];
  if (isPlainObject(results)) {
    for (const query of Object.values(results)) {
      if (!isPlainObject(query)) continue;
      for (const key of Object.keys(query)) {
        if (query[key] === null) delete query[key];
      }
    }
  }
  return response;
}

/**
 * Decode one numeric `res` body: fail-closed classification, then the
 * numeric DB-root decode with the request's grant expectations bound for
 * the DECODE ITSELF (bind → decode → clear is one synchronous block: no
 * await, so nothing is carried across an await in shared state). Every
 * designated value slot goes through the strict grant union reader
 * BEFORE any JS normalization; ordinary aliases keep the generic decode;
 * whole-request DB errors (non-batch roots) fall through unchanged.
 */
export function numericDbReply(
  bytes: Uint8Array,
  expectations: ReadonlyMap<string, GrantExpectation> | undefined,
): Record<string, unknown> {
  if (!looksLikeNumericRoot(bytes)) {
    throw new WireStrictError(
      'decode',
      'named reply to a numeric request is refused (the numeric dial never negotiates a legacy named grant)',
    );
  }
  if (expectations === undefined || expectations.size === 0) {
    return normalizeNamedShape(decodeDbResponse(bytes) as unknown as Record<string, unknown>);
  }
  bindBatchGrantSlots(expectations);
  let response: Record<string, unknown>;
  try {
    response = normalizeNamedShape(decodeDbResponse(bytes) as unknown as Record<string, unknown>);
  } finally {
    clearBatchGrantSlots();
  }
  projectCheckedGrants(response, expectations);
  return response;
}

/**
 * The checked grants of a numeric batch reply, keyed by their designated
 * alias — `undefined` for a reply that carried no grant expectation
 * (ordinary execute, or the named path). This is the ONLY source of
 * subscription ids on the numeric dial.
 */
export function takeCheckedGrants(response: object): ReadonlyMap<string, CheckedGrant> | undefined {
  const attached = (response as Record<symbol, unknown>)[CHECKED_GRANTS];
  return attached instanceof Map ? (attached as ReadonlyMap<string, CheckedGrant>) : undefined;
}
