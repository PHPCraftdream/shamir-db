/**
 * The numeric dial bridge (task #470): request-scoped grant expectations
 * and the numeric reply pipeline shared by the public TypeScript clients.
 *
 * Request side — `deriveGrantExpectations` captures, BEFORE the send, the
 * returned top-level Subscribe/Unsubscribe aliases with their sources
 * count / original unsigned id; `numericRequestForm` rewrites each
 * `queries` entry into the C4m `QueryEntry` named form: the op moves
 * under the entry's `op` field tagged with the `variant` discriminator
 * the C4m `BatchOp` adapter requires (the named builder form carries the
 * bare op key beside the metadata), the entry metadata (`return_result`,
 * `after`, `when`, `abort_on_skip`) stays at the entry level where the
 * `QueryEntry` adapter reads it, and the named-only `interner_epochs`
 * ambient-interning hint is dropped (the numeric dial sends no ambient
 * interning state; the server answers with the full delta). A request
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
  const opKeys = Object.keys(op).filter((key) => key !== 'variant');
  if (opKeys.length === 1 && typeof op['variant'] !== 'string') {
    op['variant'] = opKeys[0] as string;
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
    return decodeDbResponse(bytes) as unknown as Record<string, unknown>;
  }
  bindBatchGrantSlots(expectations);
  let response: Record<string, unknown>;
  try {
    response = decodeDbResponse(bytes) as unknown as Record<string, unknown>;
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
