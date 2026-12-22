/**
 * ShamirClient — platform-agnostic core.
 *
 * Constructed with a `Platform`; all platform specifics (crypto, sockets)
 * are delegated there. No `node:crypto`, `ws`, or WebCrypto imports here.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { VisibilityWait, VisibilityState } from '../visibility/types.js';
import { validateTransactionVisibility, normalizeWait } from '../visibility/positions.js';
import { commitTransaction } from '../visibility/commit.js';
import { waitForVisibility } from '../visibility/wait.js';
import { executeWithReceipts, requestChangesSince, type AliasReceipt, type ChangesSinceResult } from '../receipts/index.js';
import { responseError, responseFaultCode } from '../visibility/errors.js';
import { decodeActivityPage, isActivityPageWire } from '../builders/admin/activity/decode.js';
import { ActivityProtocolError } from '../builders/admin/activity/error.js';
import type { ActivityPage, ListActivityRequest } from '../builders/admin/activity/model.js';
import { activityRequest } from '../builders/admin/activity/wire.js';
import type { Platform } from '../support/platform.js';
import type { ConnectOptions as ScramConnectOptions, ConnectLocalOptions } from '../types/connection.js';
import { DEFAULT_REQUEST_TIMEOUT_MS } from '../types/connection.js';
import type { BatchResponse, TransactionInfo, IsolationLevel } from '../types/write/batch.js';
import type { ReadQuery } from '../types/read/query.js';
import type {
  CreateCursorRequest,
  FetchNextRequest,
  CancelCursorRequest,
} from '../types/read/cursor.js';
import { ShamirTimeoutError, ShamirDbError, PasswordChangedError, LoggedOutError } from '../support/errors.js';
import { CursorIterator } from './cursor-iterator.js';
import type { QueryBuildable } from './cursor-iterator.js';
import { WsFramer } from '../protocol/framing.js';
import { CURRENT_QUERY_LANG_VERSION } from '../protocol/scram.js';
import { signCanonical } from '../protocol/hmac.js';
import {
  openScramSession,
  openLocalSession,
  openKeyLoginConnect,
  openReconnectConnect,
  openReconnectLocal,
  type SessionOpened,
  type ChannelBinding,
  type KeyLoginConnectOptions,
  type KeyLoginLocalOptions,
  type ReconnectOptions,
  type ReconnectLocalOptions,
  type ReconnectState,
} from '../protocol/session/index.js';
import {
  SessionHandle,
  SequenceClaimer,
  signProofRequestFrame,
  encodeProofRequestFrame,
} from '../../session-wire/proof.js';
import type { HolderSigner } from '../../session-wire/credential.js';
import {
  decodeServerSessionFrame,
  type ServerSessionFrame,
} from '../../session-wire/session.js';
import { Db } from './db.js';
import { encodeDbRequest } from '../support/wire-dict/root/request.js';
import { NumericSession, type AbsentNames } from '../support/dictionary/numeric/session.js';
import { lowerForWire } from '../support/dictionary/numeric/executor.js';
import { deriveGrantExpectations, decodeDbReply } from '../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { SubscriptionRouter, toPushEnvelope } from './subscription-router.js';
import { DictionaryCache } from '../support/dictionary/dictionary-cache.js';
import { wireDictionaryTransport } from '../support/dictionary/dictionary-execute.js';
import { getDdlOpStatus } from './client-internals.js';
import { RestSession, type RestSessionOptions } from '../protocol/rest/session.js';
import {
  createScramUser,
  setSuperuser,
  setReplicator,
  changePassword,
  resolvePrincipal,
  logoutSession,
  kickSessions,
  type LogoutOptions,
  type PendingRequest,
  type TxOpened,
  type ScramUserCreated,
  type SuperuserSet,
  type ReplicatorSet,
} from './client-internals.js';
import { assertAuthKeyChannelAllowed } from '../builders/admin/auth-key/channel.js';
import { buildAuthKeyEnrollmentTranscript } from '../builders/admin/auth-key/wire.js';
import {
  sendAddAuthKey,
  sendBeginAuthKeyEnrollment,
  sendListAuthKeys,
  sendRevokeAuthKey,
} from '../builders/admin/auth-key/client.js';
import type {
  AuthKeyAddOptions,
  AuthKeyAdded,
  AuthKeyEnrollmentChallenge,
  AuthKeyEnrollmentOptions,
  AuthKeyListOptions,
  AuthKeyRevoked,
  AuthKeyRevokeOptions,
  AuthKeysListed,
  ActiveKeysChoice,
} from '../builders/admin/auth-key/model.js';

export type { TxOpened, ScramUserCreated, SuperuserSet, ReplicatorSet, LogoutOptions } from './client-internals.js';

export class ShamirClient {
  private readonly platform: Platform;
  private readonly framer: WsFramer;
  /**
   * Internal identity (activation / family identity, `auth_ok.session_id`):
   * keys the admin HMAC and `changePassword`. DISTINCT from the opaque
   * session handle (a bearer secret kept only in memory).
   */
  private readonly _internalIdentity: Uint8Array;
  /** Opaque session handle (bearer secret; in-memory only, redacted). */
  private readonly _handle: SessionHandle;
  private readonly _handleDigest: Uint8Array;
  private readonly _generation: bigint;
  private readonly _generationNonce: Uint8Array;
  private readonly _connectionNonce: Uint8Array;
  /** In-memory holder signer; never persisted/logged. */
  private readonly _holder: HolderSigner;
  private readonly _sequence = new SequenceClaimer();
  /** Serializes claim → sign → encode → send so sequences keep write order. */
  private _sendChain: Promise<void> = Promise.resolve();
  private readonly _serverPubKey: Uint8Array;
  private readonly _expiresAtNs: bigint;
  private readonly subscriptionRouter = new SubscriptionRouter();
  /** Per-`(db, repo)` dictionaries delivered at authorization (FK1-D §4). */
  private readonly _dictionaries: DictionaryCache;
  /** Dictionary learning and reply naming around every request. */
  private readonly _numeric: NumericSession;
  /**
   * Max query-language version advertised by the server in auth_ok / grant.
   * 0 = pre-v2 server (no id-keyed write path). Set once at connect/reconnect.
   */
  private readonly _serverQueryVersion: number;
  /**
   * Per-request deadline in ms (Finding 2.2); `0` disables it. A pending
   * request with no response within this budget rejects with a
   * {@link ShamirTimeoutError}.
   */
  private readonly _requestTimeoutMs: number;
  /**
   * NFC-normalized username from the primary login, needed by
   * `changePassword` to build `auth_message_cp`. Reconnect keeps the stored
   * in-memory username; `undefined` when the session came from
   * `ReconnectOptions` without `normalizedUser`.
   */
  private readonly _normalizedUser: string | undefined;
  /** Channel binding this session was opened with (S1); may be `undefined`. */
  private readonly _channelBinding: ChannelBinding | undefined;
  /** Pin of the server identity this session is bound to: SHA256(serverPubKey). */
  private readonly _trustedPin: Uint8Array;
  private nextRequestId = 1;
  /**
   * Terminal error recorded when the outer frame parse/shape check fails.
   * Fatal protocol violations (malformed frame, wrong role, arity or
   * element type) are `ShamirDbError`. Once set, the framer is closed and
   * every future `sendDbRequest` rejects immediately with this SAME error —
   * the client is unusable, regardless of `requestTimeoutMs`.
   */
  private _terminalError: Error | undefined;

  /**
   * In-flight requests keyed by `rid`. Concurrent callers each get their own
   * slot; the readLoop resolves/rejects them in completion order (matching the
   * server's multiplexed response order — not send order).
   */
  private readonly pending = new Map<number, PendingRequest>();

  /**
   * Optional hook called for decoded response/error frames that carry
   * neither a known `rid` nor a fatal (rid-less) error. By default such
   * frames are silently dropped.
   */
  onUnroutedFrame?: (frame: ServerSessionFrame) => void;

  private constructor(platform: Platform, opened: SessionOpened, requestTimeoutMs?: number) {
    this.platform = platform;
    this.framer = opened.framer;
    this._internalIdentity = opened.internalIdentity;
    this._handle = opened.handle;
    this._handleDigest = opened.handle.digest(platform);
    this._generation = opened.generation;
    this._generationNonce = opened.generationNonce;
    this._connectionNonce = opened.connectionNonce;
    this._holder = opened.holder;
    this._serverPubKey = opened.serverPubKey;
    this._expiresAtNs = opened.expiresAtNs;
    this._serverQueryVersion = opened.serverQueryVersion ?? 0;
    this._requestTimeoutMs = requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
    this._normalizedUser = opened.normalizedUser;
    this._channelBinding = opened.binding;
    this._trustedPin = opened.trustedPin;
    this._dictionaries = opened.dictionaries;
    // The op-60/61 control transport rides this session's execute round-trip
    // (dump and touch — FK1-D §2).
    this._numeric = new NumericSession(
      opened.dictionaries,
      wireDictionaryTransport((db, batch) => this.execute(db, batch)),
    );

    // Start the persistent read loop immediately. The loop is the sole consumer
    // of framer.recv(); it routes each incoming frame to the matching pending
    // slot by rid.
    void this.readLoop();
  }

  /** Open a WS connection, run SCRAM, and return an authenticated client. */
  static async connect(platform: Platform, opts: ScramConnectOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openScramSession(platform, opts), opts.requestTimeoutMs);
  }

  /** Local IPC (Unix socket / Named Pipe, TRANSPORT_UNIX.md); Node-only, see `openLocalSession`. */
  static async connectLocal(platform: Platform, opts: ConnectLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openLocalSession(platform, opts), opts.requestTimeoutMs);
  }

  /** Primary login with an Ed25519 credential key (hello → challenge → proofs → grant). */
  static async connectWithKey(platform: Platform, opts: KeyLoginConnectOptions | KeyLoginLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openKeyLoginConnect(platform, opts), opts.requestTimeoutMs);
  }

  /**
   * Reconnect with the in-memory {@link reconnectState} (fresh
   * challenge/proof exchange; no tickets). Throws `ReconnectRequiredError`
   * (primary login required) when rejected — never a silent fallback.
   */
  static async reconnect(platform: Platform, opts: ReconnectOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openReconnectConnect(platform, opts), opts.requestTimeoutMs);
  }

  /** Reconnect over local IPC (Unix socket / Named Pipe); Node-only. */
  static async reconnectLocal(platform: Platform, opts: ReconnectLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openReconnectLocal(platform, opts), opts.requestTimeoutMs);
  }

  private static fromOpened(platform: Platform, o: SessionOpened, requestTimeoutMs: number | undefined): ShamirClient {
    return new ShamirClient(platform, o, requestTimeoutMs);
  }

  /**
   * Internal identity (32 bytes) used for admin HMAC keying and
   * `changePassword` — DISTINCT from the opaque session handle, which is
   * never exposed as bytes.
   */
  sessionId(): Uint8Array {
    return this._internalIdentity;
  }

  /** Same as {@link trustedPin}, under the name the Rust SDK and the Node package use. */
  serverPubKeyPin(): Uint8Array {
    return this._trustedPin;
  }

  /**
   * `SHA256(server_pub_key)` (32 bytes) — the pin of the server identity this
   * session is bound to. Verified against `ConnectOptions.trustedPin` when one
   * was supplied; with `acceptNewHost` this is the captured pin. Persist it
   * and pass it back as `trustedPin` on later connections.
   */
  trustedPin(): Uint8Array {
    return this._trustedPin;
  }

  /** Absolute session expiry (unix nanoseconds). */
  expiresAtNs(): bigint {
    return this._expiresAtNs;
  }

  /**
   * Opaque session handle for later `reconnect` calls, the holder signer,
   * and the session generation. ALL are in-memory only — never persist or
   * log them; if the handle or holder is lost (process restart etc.) the
   * caller must do a primary login (`connect` / `connectWithKey`). A lost
   * or rejected reconnect never silently falls back to primary login.
   */
  sessionHandle(): SessionHandle {
    return this._handle;
  }

  /** In-memory holder signer for `reconnect`; redacted debug output. */
  holderSigner(): HolderSigner {
    return this._holder;
  }

  /**
   * What `reconnect` / `reconnectLocal` need, spread into their options:
   * handle, holder signer, server pin and identity. Never persist or log it.
   */
  reconnectState(): ReconnectState {
    return { handle: this._handle, holder: this._holder, trustedPin: this._trustedPin, internalIdentity: this._internalIdentity, normalizedUser: this._normalizedUser };
  }

  /** Session generation (incremented per reconnect grant). */
  generation(): bigint {
    return this._generation;
  }

  /**
   * Hex HMAC-SHA256 tag over `canonical`, keyed by the internal identity
   * (`SHA256("shamir-db hmac key v1\0" || internal_identity)`) — NEVER the
   * opaque session handle. The
   * "did-you-mean-it" intent tag the server requires on destructive
   * `drop_*` / migration ops. Pair with the `hmac.canonical*` builders.
   */
  hmacTagHex(canonical: Uint8Array): string {
    return signCanonical(this.platform, this._internalIdentity, canonical);
  }

  /** REST session for `authority` (`host[:port]` of the server's REST listener); ends with this connection. */
  openRestSession(authority: string, options?: RestSessionOptions): Promise<RestSession> {
    const carry = (req: object, transport: (body: Uint8Array) => Promise<Uint8Array>) =>
      this._numeric.send(req, async (r, absent) => decodeDbReply(await transport(encodeDbRequest(lowerForWire(this._dictionaries, r, absent) as never))));
    return RestSession.open({ platform: this.platform, holder: this._holder, control: (req) => this.sendDbRequest(req), carry }, authority, options);
  }

  /**
   * Persistent read loop — the sole consumer of `framer.recv()`.
   *
   * Every frame is one strict positional session envelope; routing depends
   * ONLY on the role id:
   *   • push (role 3) → subscription router by exact sub.
   *   • error (role 2) with rid → reject exactly that pending request.
   *   • error (role 2) without rid → fatal protocol error; reject all pending
   *     requests and stop the loop.
   *   • response (role 1) with rid → resolve that pending request.
   *   • neither routable → call `onUnroutedFrame`; default is silent drop.
   *
   * On socket close (`framer.recv()` rejects): every pending request is
   * rejected with the close error and the loop terminates.
   */
  private async readLoop(): Promise<void> {
    for (;;) {
      let frameBytes: Uint8Array;
      try {
        frameBytes = await this.framer.recv();
      } catch (err) {
        // Socket closed or errored — reject all pending and stop.
        const closeErr =
          err instanceof Error ? err : new Error(String(err));
        this.rejectAll(closeErr);
        return;
      }

      let frame: ServerSessionFrame;
      try {
        frame = decodeServerSessionFrame(frameBytes);
      } catch (err) {
        // Malformed frame — fatal and TERMINAL. Shape, role, arity,
        // element-type and trailing-byte refusals all land here (old client
        // request role 0 / proof role 4 inbound included); every
        // pending request rejects with a typed ShamirDbError and the loop
        // stops cleanly.
        const fatal = new ShamirDbError(
          'protocol_violation',
          `malformed response frame: ${err instanceof Error ? err.message : String(err)}`,
        );
        this._terminalError = fatal;
        this.rejectAll(fatal);
        void this.framer.close().catch(() => undefined);
        return;
      }

      if (frame.kind === 'push') {
        this.subscriptionRouter.route(toPushEnvelope(frame.push));
        continue;
      }

      if (frame.kind === 'error') {
        const rid = frame.frame.requestId;
        if (rid !== undefined) {
          // Request-scoped protocol error — reject only this request.
          const waiter = this.takePending(rid);
          if (waiter) {
            waiter.reject(new Error(`protocol error: ${frame.frame.error}`));
          }
          // If rid is unknown, the server sent an unsolicited error frame —
          // hand it to onUnroutedFrame so it isn't silently lost.
          else {
            this.onUnroutedFrame?.(frame);
          }
        } else {
          // Fatal protocol error — no rid to route to; tear down everything.
          // TERMINAL, same semantics as a malformed-frame failure: typed
          // ShamirDbError recorded, all pending rejected with that instance,
          // framer closed, loop stops, and every future request rejects with
          // the same terminal error.
          const fatal = new ShamirDbError(
            'protocol_violation',
            `protocol error: ${frame.frame.error}`,
          );
          this._terminalError = fatal;
          this.rejectAll(fatal);
          void this.framer.close().catch(() => undefined);
          return;
        }
        continue;
      }

      // Response frame.
      const rid = frame.frame.requestId;
      if (rid !== undefined) {
        const waiter = this.takePending(rid);
        if (waiter) {
          {
            let dbResponse: Record<string, unknown>;
            try {
              dbResponse = decodeDbReply(frame.frame.res, waiter.expectedGrants);
            } catch (err) {
              // Activity-specific decode classification: a body whose ROOT
              // variant is `DbResponse::ActivityPage` but whose wire payload
              // the numeric decoder refuses is a malformed activity page
              // (`shape_mismatch`); a non-ActivityPage root or an
              // unparseable body (e.g. msgpack nil) is
              // `unexpected_response`.
              waiter.reject(
                waiter.expectedResponse !== undefined
                  ? isActivityPageWire(frame.frame.res)
                    ? new ActivityProtocolError(
                        'shape_mismatch',
                        'activity page reply carries a malformed ActivityPage wire payload',
                      )
                    : new ActivityProtocolError(
                        'unexpected_response',
                        'Expected a decodable activity page response',
                      )
                  : err instanceof Error ? err : new Error(String(err)),
              );
              continue;
            }
            if (waiter.expectedResponse !== undefined) {
              // Activity-specific validation runs BEFORE the generic missing/
              // non-string `kind` guard: for an `expectedResponse` request a
              // non-map nested response (e.g. msgpack nil) is classified as
              // ActivityProtocolError('unexpected_response'), not as the
              // generic ShamirDbError an ordinary request would see.
              const kind = dbResponse !== null &&
                  typeof dbResponse === 'object' && !Array.isArray(dbResponse)
                ? (dbResponse as Record<string, unknown>).kind
                : undefined;
              if (kind !== waiter.expectedResponse && kind !== 'error') {
                waiter.reject(new ActivityProtocolError('unexpected_response', 'Expected an activity page response'));
                continue;
              }
            } else if (
              dbResponse === null || typeof dbResponse !== 'object' ||
              Array.isArray(dbResponse) ||
              typeof dbResponse.kind !== 'string'
            ) {
              // Finding: a nested response whose `kind` is absent or not a
              // string must never be delivered to the caller: reject typed
              // instead of resolving with an unclassifiable record.
              waiter.reject(
                new ShamirDbError(
                  'protocol_violation',
                  'response is not a record with a string `kind`',
                ),
              );
              continue;
            }
            if (
              dbResponse.kind === 'error' ||
              dbResponse.kind === 'as_of_visibility_timeout'
            ) {
              // Finding 2.1: surface a typed ShamirDbError carrying the
              // server's `code` + a `retryable` classification, instead of an
              // opaque interpolated-string Error the caller has to regex.
              //
              // Numeric WireFault contract (FK1 §15): the error reply carries
              // the numeric fault code ONLY — there is no `message` member on
              // the wire and the design forbids free text. The prose is
              // rendered locally from the code -> text table, so a well-formed
              // error reply is any record with a string `code`.
              const code = responseFaultCode(dbResponse);
              if (typeof code !== 'string') {
                waiter.reject(
                  new ShamirDbError(
                    'protocol_violation',
                    'error response is not a record with a string `code`',
                  ),
                );
              } else {
                waiter.reject(responseError(dbResponse));
              }
            } else {
              waiter.resolve(dbResponse);
            }
          }
          continue;
        }
        // rid present but not in pending — unrouted (e.g. late/stale reply).
      }

      // Unroutable response frame (rid-less or unknown rid).
      this.onUnroutedFrame?.(frame);
    }
  }

  /**
   * Remove and return the pending slot for `rid`, clearing its timeout timer
   * (Finding 2.2) so a settled request never fires a spurious timeout.
   */
  private takePending(rid: number): PendingRequest | undefined {
    const waiter = this.pending.get(rid);
    if (waiter) {
      this.pending.delete(rid);
      if (waiter.timer !== undefined) clearTimeout(waiter.timer);
    }
    return waiter;
  }

  /** Reject every pending request with `err`, clearing timers and the map. */
  private rejectAll(err: Error): void {
    for (const waiter of this.pending.values()) {
      if (waiter.timer !== undefined) clearTimeout(waiter.timer);
      waiter.reject(err);
    }
    this.pending.clear();
  }

  /**
   * Round-trip one `DbRequest` and return the decoded `DbResponse` object.
   *
   * Calls are CONCURRENT: each request is assigned a unique `rid` and
   * registered in the pending map before the frame is sent (eliminating the
   * race between a fast server response and registration). The persistent
   * `readLoop` demultiplexes responses by `rid`, so multiple overlapping
   * round-trips (`Promise.all([db.run(a), db.run(b)])`) proceed in parallel
   * and resolve in server-completion order — not send order.
   *
   * On send failure the pending slot is removed immediately and the returned
   * promise rejects with the send error.
   */
  private sendDbRequest(req: object, expectedResponse?: PendingRequest['expectedResponse']): Promise<Record<string, unknown>> {
    return this._numeric.send(req, (r, absent) => this.roundtrip(r, absent, expectedResponse));
  }

  private roundtrip(req: object, absent: AbsentNames, expectedResponse?: PendingRequest['expectedResponse']): Promise<Record<string, unknown>> {
    // Terminal client: a fatal outer-frame failure already closed the framer;
    // every future request rejects IMMEDIATELY with that same typed error —
    // no send, no pending slot, and no dependence on `requestTimeoutMs`.
    if (this._terminalError !== undefined) {
      return Promise.reject(this._terminalError);
    }
    const rid = this.nextRequestId++;

    return new Promise<Record<string, unknown>>((resolve, reject) => {
      // Register BEFORE sending to avoid missing a fast response.
      const expectedGrants = deriveGrantExpectations((req as { batch?: object }).batch ?? {});
      const slot: PendingRequest = { resolve, reject, expectedResponse, expectedGrants };
      this.pending.set(rid, slot);

      // Finding 2.2: arm a per-request deadline. Without this a Ping /
      // TxCommit / CreateScramUser (none bounded by the server's
      // `max_execution_time_secs`) or a lost response id would hang the caller
      // forever. On fire, reject with a typed, retryable timeout and drop the
      // slot; a late response then routes to nothing (harmless).
      if (this._requestTimeoutMs > 0) {
        slot.timer = setTimeout(() => {
          if (this.pending.get(rid) === slot) {
            this.pending.delete(rid);
            reject(new ShamirTimeoutError('request', this._requestTimeoutMs));
          }
        }, this._requestTimeoutMs);
        // Do not keep the Node event loop alive solely for this timer.
        (slot.timer as { unref?: () => void }).unref?.();
      }

      let body: Uint8Array;
      try {
        // FK1-D §4: lower through the authorization-delivered dictionaries —
        // the `[repo, Inc]` scope table attaches from the cache and INSERT
        // rows lower to id-keyed msgpack through the delivered map.
        const loweredRequest = lowerForWire(this._dictionaries, req, absent);
        body = encodeDbRequest(loweredRequest as never);
      } catch (err) {
        this.takePending(rid);
        reject(err instanceof Error ? err : new Error(String(err)));
        return;
      }

      // Serialize claim sequence → sign proof → encode → send through a
      // single chain so BigInt sequence numbers stay in real write order even
      // when the holder signer is async (WebCrypto / Ed25519).
      let claimed = false;
      const op = async (): Promise<void> => {
        const sequence = this._sequence.claim();
        claimed = true;
        const frame = await signProofRequestFrame(
          this.platform,
          {
            handleDigest: this._handleDigest,
            generation: this._generation,
            connectionNonce: this._connectionNonce,
            generationNonce: this._generationNonce,
            sequence,
            requestId: rid,
            body,
          },
          this._holder,
        );
        this.framer.send(encodeProofRequestFrame(frame.authenticatedBytes, frame.proof));
      };
      const run = this._sendChain.then(op, op); // never poison the chain
      this._sendChain = run.then(() => undefined, () => undefined);
      run.then(undefined, (err: unknown) => {
        this.takePending(rid); // no-op if already timed out
        // If the sequence was claimed, the server's sequence expectation is
        // now broken: terminate the connection rather than send a later
        // frame with a gap.
        if (claimed && this._terminalError === undefined) {
          const terminal = new ShamirDbError(
            'protocol_violation',
            'request signing or send failed',
          );
          this._terminalError = terminal;
          this.rejectAll(terminal);
          void this.framer.close().catch(() => undefined);
        }
        reject(err instanceof Error ? err : new Error(String(err)));
      });
    });
  }

  /**
   * Health-check ping — zero DB cost. Returns the decoded `DbResponse`
   * (`{ kind: "pong" }`). Uses `DbRequest::Ping`.
   */
  async ping(): Promise<object> {
    return this.sendDbRequest({ op: 'ping' });
  }

  /**
   * Execute a BatchRequest against `db`. Returns the unwrapped
   * {@link BatchResponse} (the server's `DbResponse::Batch.response`), so
   * callers read `.results` / `.execution_plan` / `.transaction` directly —
   * matching the napi binding's ergonomics. Throws on transport, protocol,
   * or DB-layer (`kind:"error"`) failures.
   *
   * `BatchRequest.interner_epochs` (member 11) is a retired tombstone: the
   * encoder refuses it, so no epoch attachment happens here.
   */
  async execute(db: string, batch: object, visibilityWait?: VisibilityWait): Promise<BatchResponse> {
    const enrichedBatch: Record<string, unknown> =
      typeof batch === 'object' && batch !== null
        ? { ...(batch as Record<string, unknown>) }
        : { ...(batch as object) };
    if (visibilityWait !== undefined) enrichedBatch.visibility_wait = normalizeWait(visibilityWait);
    const r = await this.sendDbRequest({ op: 'execute', query_version: CURRENT_QUERY_LANG_VERSION, db, batch: enrichedBatch });
    // DbResponse::Batch is `{ kind: "batch", response: BatchResponse }` —
    // unwrap the envelope so callers get the BatchResponse directly.
    if (r.kind === 'batch' && r.response !== undefined) {
      const response = r.response as BatchResponse;
      if (response.transaction != null) validateTransactionVisibility(response.transaction);
      return response;
    }
    throw new Error(
      `unexpected DbResponse kind for execute: ${(r.kind as string) ?? 'missing'}`,
    );
  }

  /**
   * The authorization-delivered dictionary cache (FK1-D §4): per-`(db, repo)`
   * name ↔ id mirrors plus the exact `Inc` per repo, wholesale-replaced at
   * every fresh auth or reconnect grant. Read-only via this accessor.
   */
  get dictionaries(): DictionaryCache {
    return this._dictionaries;
  }

  /**
   * Max query-language version advertised by the server. `0` means pre-v2.
   */
  serverQueryVersion(): number {
    return this._serverQueryVersion;
  }

  /**
   * The entry of the builders' `.execute()`. {@link ShamirClient.execute}
   * learns dictionaries and names the reply itself, so this is the same call.
   */
  async executeWithTouch(db: string, batch: object): Promise<BatchResponse> {
    return this.execute(db, batch);
  }

  // ── Interactive (multi-call) transactions ─────────────────────────

  /**
   * Open an interactive transaction scoped to a single `repo`. Returns the
   * minted handle + the snapshot version it reads at. `isolation` is
   * `"snapshot"` (default) | `"serializable"`.
   */
  async txBegin(
    db: string,
    repo: string,
    isolation?: IsolationLevel,
  ): Promise<TxOpened> {
    const r = await this.sendDbRequest({
      op: 'tx_begin',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db,
      repo,
      ...(isolation !== undefined ? { isolation } : {}),
    });
    if (r.kind !== 'tx_opened') {
      throw new Error(`unexpected DbResponse kind for tx_begin: ${r.kind}`);
    }
    return {
      tx_handle: r.tx_handle as number,
      snapshot_version: r.snapshot_version as number | bigint,
      isolation: r.isolation as string,
    };
  }

  /**
   * Run a batch inside an open interactive transaction. State accumulates in
   * the parked transaction (no commit). Returns the {@link BatchResponse}
   * (its `.transaction` stays null — there is no per-call commit outcome yet).
   */
  async txExecute(
    db: string,
    txHandle: number,
    batch: object,
  ): Promise<BatchResponse> {
    const r = await this.sendDbRequest({ op: 'tx_execute', query_version: CURRENT_QUERY_LANG_VERSION, db, tx_handle: txHandle, batch });
    if (r.kind === 'tx_batch' && r.response !== undefined) {
      return r.response as BatchResponse;
    }
    throw new Error(`unexpected DbResponse kind for tx_execute: ${r.kind}`);
  }

  /** Settlement observation; open a fresh snapshot afterwards. */
  waitForVisibility(db: string, repo: string, version: bigint, wait: VisibilityWait): Promise<VisibilityState> {
    return waitForVisibility((req) => this.sendDbRequest(req), db, repo, version, wait);
  }

  async txCommit(db: string, txHandle: number, visibilityWait?: VisibilityWait): Promise<TransactionInfo> {
    return commitTransaction((req) => this.sendDbRequest(req), db, txHandle, visibilityWait);
  }

  executeWithReceipts(db: string, batch: object, visibilityWait?: VisibilityWait): Promise<{ response: BatchResponse; receipts: AliasReceipt[] }> { return executeWithReceipts(this, db, batch, visibilityWait); }
  changesSince(db: string, repo: string, cursor: number | bigint, limit?: number): Promise<ChangesSinceResult> { return requestChangesSince(this, db, repo, cursor, limit); }

  /** Roll back (abort) an open interactive transaction. */
  async txRollback(db: string, txHandle: number): Promise<void> {
    const r = await this.sendDbRequest({
      op: 'tx_rollback',
      db,
      tx_handle: txHandle,
    });
    if (r.kind !== 'tx_rolled_back') {
      throw new Error(`unexpected DbResponse kind for tx_rollback: ${r.kind}`);
    }
  }

  async listActivity(db: string, request: ListActivityRequest): Promise<ActivityPage> {
    const response = await this.sendDbRequest(activityRequest(db, request), 'activity_page');
    return decodeActivityPage(response.page);
  }

  // ── SCRAM user provisioning ───────────────────────────────────────

  /**
   * Create a SCRAM-authenticatable user (one that can log in over the wire).
   * Requires a superuser session AND an HMAC confirmation tag — the tag is
   * unconditional (every call signs it), mirroring `setSuperuser`'s gate
   * (task #604). The server runs Argon2id with its KDF defaults and writes
   * the durable user record. `roles: ["superuser"]` grants admin powers;
   * other strings are app-defined.
   */
  async createScramUser(
    name: string,
    password: string,
    roles: string[] = [],
  ): Promise<ScramUserCreated> {
    return createScramUser(name, password, roles, (req) => this.sendDbRequest(req), (canonical) => this.hmacTagHex(canonical));
  }

  /**
   * Grant or revoke superuser status on an existing SCRAM-directory user
   * (top-level `DbRequest::SetSuperuser`, NOT a `BatchOp`). Requires an
   * already-superuser session AND an HMAC confirmation tag — the tag is
   * unconditional (every call signs it via this session's HMAC key).
   * Mirrors `createScramUser`'s top-level shape; the signed wire op is
   * built by the `setSuperuser` admin builder.
   */
  async setSuperuser(user: string, on: boolean): Promise<SuperuserSet> {
    return setSuperuser(user, on, (req) => this.sendDbRequest(req), (canonical) => this.hmacTagHex(canonical));
  }

  /**
   * Grant or revoke replicator status on an existing SCRAM-directory user
   * (top-level `DbRequest::SetReplicator`, NOT a `BatchOp`, task #621).
   * Requires an already-superuser session AND an HMAC confirmation tag —
   * the tag is unconditional (every call signs it via this session's HMAC
   * key). Mirrors `setSuperuser`'s top-level shape and gate exactly; the
   * signed wire op is built by the `setReplicator` admin builder.
   */
  async setReplicator(user: string, on: boolean): Promise<ReplicatorSet> {
    return setReplicator(user, on, (req) => this.sendDbRequest(req), (canonical) => this.hmacTagHex(canonical));
  }

  /** List the authenticated principal's auth keys. Forbidden over the browser-profile channel; REST has no client binding (server enforces). */
  async listAuthKeys(options?: AuthKeyListOptions): Promise<AuthKeysListed> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendListAuthKeys((req) => this.sendDbRequest(req), options);
  }

  /** Begin auth-key enrollment: the server issues a challenge. */
  async beginAuthKeyEnrollment(
    publicKey: Uint8Array,
    label: string,
    options?: AuthKeyEnrollmentOptions,
  ): Promise<AuthKeyEnrollmentChallenge> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendBeginAuthKeyEnrollment((req) => this.sendDbRequest(req), publicKey, label, options);
  }

  /** What the new key signs for `addAuthKey`: this session's server and account (or `forUser`). */
  authKeyEnrollmentTranscript(
    publicKey: Uint8Array,
    challenge: AuthKeyEnrollmentChallenge,
    options?: AuthKeyListOptions,
  ): Uint8Array {
    const account = options?.forUser ?? this._normalizedUser;
    return buildAuthKeyEnrollmentTranscript(this.platform, this._serverPubKey, account, publicKey, challenge);
  }

  /** Complete auth-key enrollment with the transcript signature. */
  async addAuthKey(
    challengeId: string,
    publicKey: Uint8Array,
    signature: Uint8Array,
    options?: AuthKeyAddOptions,
  ): Promise<AuthKeyAdded> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendAddAuthKey((req) => this.sendDbRequest(req), challengeId, publicKey, signature, options);
  }

  /** Revoke an auth key by id. */
  async revokeAuthKey(kid: string, options?: AuthKeyRevokeOptions): Promise<AuthKeyRevoked> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendRevokeAuthKey((req) => this.sendDbRequest(req), kid, options);
  }

  /**
   * Change the password for the currently-authenticated user (spec §12.5):
   * challenge, then SCRAM proof-of-old-password + pre-derived new
   * credentials. `activeKeys` is mandatory: `'keep_active'` keeps the login
   * keys, `'revoke_all'` revokes every one. On success every session of this
   * user ends, this one included: the client closes, later requests reject
   * with {@link PasswordChangedError}; log in with the new password.
   * A reconnect from `reconnectState()` keeps the username it needs.
   * In a session opened with the bootstrap token, `oldPassword` is that token:
   * the account's first password can be chosen there, once.
   */
  async changePassword(
    oldPassword: string,
    newPassword: string,
    activeKeys: ActiveKeysChoice,
  ): Promise<void> {
    await changePassword(oldPassword, newPassword, activeKeys, this.platform, this._internalIdentity, this._normalizedUser, this._channelBinding, (req) => this.sendDbRequest(req));
    this._terminalError ??= new PasswordChangedError();
    void this.framer.close().catch(() => undefined);
  }

  /**
   * Resolve a username to its real server-assigned `principal64` — a stable
   * 64-bit projection of the random 128-bit `user_id` the directory mints at
   * user creation (task #548). Backed by `ListOp::Users` against the durable
   * principal directory; this is a real network round-trip, NOT a
   * client-side hash.
   *
   * Required by callers of `chown` / `addGroupMember` / `removeGroupMember`,
   * whose wire parameter is a `u64` principal id (never a username string).
   * Throws `Error("no such user: <username>")` when the name is unknown.
   *
   * Uses the `"default"` db context like other Root-scoped admin convenience
   * calls on this client — `ListOp::Users` is authorised at
   * `ResourcePath::Root` (admin_list.rs:77-80) and is NOT database-scoped
   * server-side, so any db context the caller can traverse works; `"default"`
   * matches the established pattern in `createUser`/`grantRole` callers.
   */
  async resolvePrincipal(username: string): Promise<bigint> {
    return resolvePrincipal(username, (execDb, execBatch) => this.execute(execDb, execBatch));
  }

  /**
   * Open a server-side cursor over `query` on database `db` and return an
   * idiomatic {@link CursorIterator} — usable via
   * `for await (const record of client.streamCursor(...)) { ... }`.
   * `pageSize` bounds the first (and, by default, every subsequent) page.
   *
   * `sendDbRequest` is `private`, so `CursorIterator` (a separate module)
   * cannot call it directly — this method injects a bound closure instead
   * (dependency injection over visibility widening), the same pattern
   * `execute` follows for `sendDbRequest` itself.
   */
  streamCursor(
    db: string,
    query: ReadQuery | QueryBuildable,
    pageSize: number,
  ): CursorIterator {
    return new CursorIterator((req) => this.sendDbRequest(req), db, query, pageSize);
  }

  /**
   * Send a raw cursor-lifecycle request (`create_cursor` / `fetch_next` /
   * `cancel_cursor`, as built by `builders/cursor.ts`) and return the
   * decoded `DbResponse`. Deliberately narrow: unlike a general
   * `sendDbRequest` widening, this only accepts the cursor op shapes —
   * exists so tests can drive a follow-up request against a cursor id
   * obtained from a live {@link CursorIterator} (via its `cursorId`
   * property) to prove server-side state (e.g. that `cancel_cursor` / a
   * drained cursor actually removed the registry entry), mirroring FG-5c's
   * Rust test's use of the crate-internal `Client::roundtrip`.
   */
  async probeCursorOp(
    req: CreateCursorRequest | FetchNextRequest | CancelCursorRequest,
  ): Promise<Record<string, unknown>> {
    return this.sendDbRequest(req);
  }

  /**
   * Poll a DDL operation's status by its operation ID.
   *
   * Returns the full `DdlOpStatus` if found, `null` if the operation is unknown
   * (GC'd, never existed, or a pre-RFC op that had no op_id).
   *
   * This is the mechanism that allows a client to learn whether a crashed-and-recovered
   * DDL op actually completed after a server restart.
   *
   * @throws {ShamirDbError} If the server returns an error (including `not_supported`
   *   for old servers that don't understand this request).
   */
  async getDdlOpStatus(
    db: string,
    repo: string,
    table: string,
    opId: string
  ): Promise<import('../types/write/batch.js').DdlOpStatus | null> {
    return getDdlOpStatus(db, repo, table, opId, (req) => this.sendDbRequest(req));
  }

  /**
   * Return a bound {@link Db} handle for `name`. Subsequent calls via
   * the handle (`db.run(...)`, `db.query(...)`, `db.batch(...)`, etc.)
   * automatically thread the client and database name — no re-threading.
   */
  db(name: string): Db {
    return new Db(this, name);
  }

  /** Access the subscription router for registering/unregistering push handlers. */
  get subscriptions(): SubscriptionRouter {
    return this.subscriptionRouter;
  }

  /**
   * End this session on the server, then erase its handle, holder key and
   * identity and close. With `otherSessions` every other session of this
   * user ends too. Resolves to the number of sessions ended; the secrets are
   * erased even when the request fails. Enrolled login keys are untouched.
   */
  async logout(options: LogoutOptions = {}): Promise<number> {
    try {
      return await logoutSession(options, (req) => this.sendDbRequest(req));
    } finally {
      this._terminalError ??= new LoggedOutError();
      for (const secret of [this._internalIdentity, this._generationNonce, this._connectionNonce]) secret.fill(0);
      this._handle.destroy();
      this._holder.destroy?.();
      void this.framer.close().catch(() => undefined);
    }
  }

  /** Superuser: end the sessions of `user`, or the one with `session` as `session_handle`. */
  async kickSessions(user: string, session?: number | bigint): Promise<number> {
    return kickSessions(user, session, (req) => this.sendDbRequest(req), (canonical) => this.hmacTagHex(canonical));
  }

  /** Close the WS (normal closure). Idempotent. The session stays reconnectable; see {@link logout}. */
  async close(): Promise<void> {
    await this.framer.close();
  }
}

