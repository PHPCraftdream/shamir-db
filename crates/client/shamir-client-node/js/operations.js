// What a client offers beyond a batch: transactions, cursors, subscriptions,
// point reads, operator calls, login keys and signing. Requests are built and
// lowered by `@shamir/client`; nothing here spells a name or a field id.

'use strict';

const { repeatable, typed } = require('./errors.js');
const { snapshot, publicNumbers, loadNumeric, loadSdk } = require('./numeric.js');
const { Subscription } = require('./subscription.js');
const { isBytes, requireText, toU64, toBuffer } = require('./validate.js');

/** A builder or its built object, copied before the first `await`. */
function built(value) {
  return snapshot(typeof value?.build === 'function' ? value.build() : value);
}

function bytes(value, name) {
  if (!isBytes(value)) throw new TypeError(`${name} must be bytes`);
  return toBuffer(value);
}

/**
 * The methods added to `ShamirClient`. `bridge` is what `wrapper.js` owns: the
 * native methods, the executor of a client and the reply errors.
 */
function operations({ native, executorFor, ownError, throwIfError, faultError }) {
  /** One executor call with public numbers out and this package's errors. */
  async function run(client, operation) {
    const executor = await executorFor(client);
    try {
      return publicNumbers(await operation(executor));
    } catch (error) {
      throw ownError(error);
    }
  }

  /** One builder request answered by its `DbResponse`. */
  async function send(client, make) {
    const sdk = await loadSdk();
    return run(client, (executor) => executor.request(make(sdk)));
  }

  /** A native call whose numeric reply carries no names. */
  async function reply(client, pending) {
    const buf = await typed(pending);
    throwIfError(buf);
    const { decodeDbReply } = await loadNumeric();
    return publicNumbers(decodeDbReply(buf));
  }

  const call = (client, method, ...args) => native[method].call(client, ...args);

  return {
    // ── interactive transactions ──────────────────────────────────────
    txBegin(db, repo, isolation) {
      return run(this, (executor) => executor.txBegin(db, repo, isolation));
    },
    async txExecute(db, txHandle, batch) {
      const copy = snapshot(batch);
      return run(this, (executor) => executor.txExecute(db, txHandle, copy));
    },
    async txCommit(db, txHandle, visibilityWait) {
      const wait = snapshot(visibilityWait);
      return run(this, (executor) => executor.txCommit(db, txHandle, wait));
    },
    txRollback(db, txHandle) {
      return run(this, (executor) => executor.txRollback(db, txHandle));
    },
    async waitForVisibility(db, repo, version, wait) {
      const copy = snapshot(wait);
      return run(this, (executor) => executor.waitForVisibility(db, repo, version, copy));
    },

    // ── cursors ───────────────────────────────────────────────────────
    async createCursor(db, query, pageSize) {
      const copy = built(query);
      return send(this, ({ createCursor }) => createCursor(db, copy, pageSize));
    },
    fetchNext(cursorId, pageSize) {
      return send(this, ({ fetchNext }) => fetchNext(cursorId, pageSize));
    },
    cancelCursor(cursorId) {
      return send(this, ({ cancelCursor }) => cancelCursor(cursorId));
    },
    /** One record at a time; leaving a `for await` loop cancels the cursor. */
    async streamCursor(db, query, pageSize) {
      const copy = built(query);
      const { CursorIterator } = await loadSdk();
      const executor = await executorFor(this);
      const cursor = new CursorIterator((request) => executor.request(request), db, copy, pageSize);
      return {
        get cursorId() {
          return publicNumbers(cursor.cursorId);
        },
        async next() {
          try {
            const step = await cursor.next();
            return step.done ? step : { done: false, value: publicNumbers(step.value) };
          } catch (error) {
            // A handle the server has dropped is not cancelled again.
            if (error?.code === 'cursor_not_found' || error?.code === 'cursor_expired') cursor.terminate();
            throw ownError(error);
          }
        },
        /** Records per page for every fetch from now on. */
        setPageSize(size) {
          cursor.setPageSize(size);
          return this;
        },
        return: () => cursor.return(),
        close: () => cursor.close(),
        [Symbol.asyncIterator]() {
          return this;
        },
      };
    },

    // ── subscriptions ─────────────────────────────────────────────────
    /** Subscribe with one `subscribe(...)` op of `@shamir/client`. */
    async subscribe(db, op) {
      const entry = built(op);
      const { Batch } = await loadSdk();
      const batch = Batch.create('subscribe').add('subscribe', entry).build();
      const grant = (await this.execute(db, batch)).results.subscribe.value;
      if (grant.error !== undefined) throw faultError(grant.error.code);
      return this.subscription(db, entry, grant.sub);
    },
    /** The pushes of a subscription an `execute` of this client was granted. */
    async subscription(db, op, subId) {
      requireText(db, 'db');
      const id = toU64(subId, 'subId');
      const entry = built(op);
      const executor = await executorFor(this);
      const name = executor.subscription(db, entry);
      call(this, 'openSubscription', id);
      return new Subscription({
        native,
        client: this,
        db,
        id,
        name: (data) => name(data).catch((error) => {
          throw ownError(error);
        }),
      });
    },

    // ── point reads and status ────────────────────────────────────────
    /** `id` is the `_id` of a row, or its 16 bytes; a missing record throws `not_found`. */
    async getRecord(db, repo, table, id) {
      const key = typeof id === 'string' ? call(this, 'recordIdBytes', id) : Buffer.from(bytes(id, 'id'));
      return run(this, (executor) => executor.getRecord(db, repo, table, new Uint8Array(key)));
    },
    operatorStatus() {
      return run(this, (executor) => executor.status());
    },
    getDdlOpStatus(db, repo, table, opId) {
      return run(this, (executor) => executor.ddlOpStatus(db, repo, table, opId));
    },

    // ── operator calls (superuser) ────────────────────────────────────
    async setSuperuser(user, on) {
      requireText(user, 'user');
      if (typeof on !== 'boolean') throw new TypeError('on must be a boolean');
      throwIfError(await typed(call(this, 'setSuperuser', user, on)));
    },
    async listActivity(db, request) {
      const copy = snapshot(request);
      const { activityRequest } = await loadNumeric();
      return (await run(this, (executor) => executor.request(activityRequest(db, copy)))).page;
    },
    async cancelRequest(db, requestExecId) {
      const id = toU64(requestExecId, 'requestExecId');
      return (await reply(this, repeatable(call(this, 'cancelRequest', db, id)))).outcome;
    },
    async cancelTx(db, txHandle) {
      const handle = toU64(txHandle, 'txHandle');
      return (await reply(this, repeatable(call(this, 'cancelTx', db, handle)))).outcome;
    },
    async cancelCursorAdmin(db, cursorId) {
      const id = toU64(cursorId, 'cursorId');
      return (await reply(this, repeatable(call(this, 'cancelCursorAdmin', db, id)))).outcome;
    },
    async listShapeStats(db, { repo, limit } = {}) {
      requireText(repo, 'repo');
      return (await reply(this, repeatable(call(this, 'listShapeStats', db, repo, limit)))).page;
    },
    async resetShapeStats(db, { repo } = {}) {
      requireText(repo, 'repo');
      await reply(this, call(this, 'resetShapeStats', db, repo));
    },
    /** The journal holds of `repo`, kept for replicas' first loads. */
    async listJournalHolds(db, { repo } = {}) {
      requireText(repo, 'repo');
      const { Batch, listJournalHolds } = await loadSdk();
      const batch = Batch.create('journal_holds').add('holds', listJournalHolds(repo)).build();
      return (await this.execute(db, batch)).results.holds.records[0].journal_holds;
    },
    async cancelJournalHold(db, { repo, id } = {}) {
      requireText(repo, 'repo');
      requireText(id, 'id');
      const { Batch, cancelJournalHold } = await loadSdk();
      const batch = Batch.create('journal_holds').add('cancel', cancelJournalHold(repo, id)).build();
      await this.execute(db, batch);
    },

    // ── signing and login keys ────────────────────────────────────────
    /** The signer the destructive builders of `@shamir/client` take. */
    hmacTagHex(canonical) {
      return call(this, 'hmacTagHex', bytes(canonical, 'canonical'));
    },
    async listAuthKeys(options) {
      const copy = snapshot(options);
      return send(this, ({ listAuthKeys }) => listAuthKeys(copy));
    },
    async beginAuthKeyEnrollment(publicKey, label, options) {
      const key = snapshot(publicKey);
      const copy = snapshot(options);
      return send(this, ({ beginAuthKeyEnrollment }) => beginAuthKeyEnrollment(key, label, copy));
    },
    /** What the new key signs for `addAuthKey`. */
    authKeyEnrollmentTranscript(publicKey, challenge, { forUser } = {}) {
      return call(
        this,
        'authKeyEnrollmentTranscript',
        bytes(publicKey, 'publicKey'),
        challenge.challenge_id,
        bytes(challenge.nonce, 'challenge.nonce'),
        toU64(challenge.expires_at_ns, 'challenge.expires_at_ns'),
        forUser,
      );
    },
    async addAuthKey(challengeId, publicKey, signature, options) {
      const key = snapshot(publicKey);
      const tag = snapshot(signature);
      const copy = snapshot(options);
      const added = await send(this, ({ addAuthKey }) => addAuthKey(challengeId, key, tag, copy));
      return added.key;
    },
    async revokeAuthKey(kid, options) {
      const copy = snapshot(options);
      return (await send(this, ({ revokeAuthKey }) => revokeAuthKey(kid, copy))).kid;
    },
  };
}

module.exports = { operations };
