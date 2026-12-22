// The errors of the session, the envelope, the deadline and the REST listener,
// and the parser of the exact reasons `infra_error` in `src/lib.rs` writes for them.

'use strict';

/**
 * A SCRAM login met a server with no `trustedPin` and without `acceptNewHost`:
 * it stopped before any password-derived byte was sent. Show `presentedPin`
 * (`SHA256(server_pub_key)`, 32 bytes) to the user, then retry with it as
 * `trustedPin`. Mirrors the TS SDK's `UnknownServerError`.
 */
class UnknownServerError extends Error {
  constructor(presentedPin) {
    super('unknown server: no trustedPin and acceptNewHost is not set');
    this.name = 'UnknownServerError';
    this.code = 'unknown_server';
    this.retryable = false;
    this.presentedPin = presentedPin;
  }
}

/**
 * The client's password change succeeded, so the server ended every session of
 * the account. Log in again with the new password.
 */
class PasswordChangedError extends Error {
  constructor() {
    super(
      'password changed: the server ended every session of this account; log in with the new password',
    );
    this.name = 'PasswordChangedError';
    this.code = 'password_changed';
    this.retryable = false;
  }
}

/**
 * The connection is over. What a request in flight did on the server is
 * unknown, so this is never retryable as it stands; `unknownOutcome` is
 * `false` where the call changes nothing.
 */
class ConnectionClosedError extends Error {
  constructor(cause) {
    super(`connection closed (${cause})`);
    this.name = 'ConnectionClosedError';
    this.code = 'connection_closed';
    this.cause = cause;
    this.retryable = false;
    this.unknownOutcome = true;
  }
}

/** The server refused the request envelope; `code` is the server's. */
class ServerEnvelopeError extends Error {
  constructor(code) {
    super(`server error [${code}]`);
    this.name = 'ServerEnvelopeError';
    this.code = code;
    this.retryable = false;
    // These two can report a failure after the request was dispatched.
    this.unknownOutcome = code === 'application_error' || code === 'internal_error';
  }
}

/** The session cannot be continued: log in again. */
class ReconnectRequiredError extends Error {
  constructor() {
    super('primary login required');
    this.name = 'ReconnectRequiredError';
    this.code = 'reconnect_required';
    this.requiresPrimaryLogin = true;
    this.retryable = false;
  }
}

/**
 * The server is not the pinned one: its key differs, or its proof of the key
 * did not verify. A verified signed rotation is in `rotation`; it is never
 * accepted by itself: confirm `rotation.newPin` out of band, then pass it as
 * `trustedPin`. Mirrors the TS SDK's `ServerIdentityChangedError`.
 */
class ServerIdentityChangedError extends Error {
  constructor(reason, presentedPin, rotation) {
    super(rotation === undefined
      ? `server identity changed (${reason})`
      : `server identity changed (${reason}): rotation pending, `
        + `transition until ${rotation.transitionUntilNs}`);
    this.name = 'ServerIdentityChangedError';
    this.code = 'server_identity_changed';
    this.reason = reason;
    this.retryable = false;
    this.presentedPin = presentedPin;
    this.rotation = rotation;
  }
}

/**
 * No reply within `requestTimeoutMs`. The server may still apply the request:
 * the outcome is unknown and a blind retry could apply it twice.
 */
class RequestTimeoutError extends Error {
  constructor(message) {
    super(message);
    this.name = 'RequestTimeoutError';
    this.code = 'client_timeout';
    this.phase = 'request';
    this.retryable = false;
    this.acknowledgement = 'unknown';
    this.unknownOutcome = true;
  }
}

/**
 * The connection or the login did not finish within `connectTimeoutMs` or
 * `handshakeTimeoutMs`. No request was sent, so trying again is safe.
 */
class ConnectTimeoutError extends Error {
  constructor(phase, message) {
    super(message);
    this.name = 'ConnectTimeoutError';
    this.code = 'client_timeout';
    this.phase = phase;
    this.retryable = true;
    this.unknownOutcome = false;
  }
}

/** The REST listener refused a request. A 500 does not prove a write was not applied. */
class RestHttpError extends Error {
  constructor(status) {
    super(`REST request failed (HTTP ${status})`);
    this.name = 'RestHttpError';
    this.code = 'rest_status';
    this.status = status;
    this.retryable = status === 408 || status === 429 || status === 503;
  }
}

/**
 * The REST request was sent and no usable reply arrived. A write may have been
 * applied: never resend it.
 */
class RestUnknownOutcomeError extends Error {
  constructor(detail) {
    super(`REST outcome unknown: ${detail}`);
    this.name = 'RestUnknownOutcomeError';
    this.code = 'rest_unknown_outcome';
    this.unknownOutcome = true;
    this.retryable = false;
  }
}

const REASONS = [
  [/^unknown_server:([0-9a-f]{64})$/, ([, pin]) => new UnknownServerError(Buffer.from(pin, 'hex'))],
  [/^password_changed$/, () => new PasswordChangedError()],
  [/^connection_closed:(.*)$/s, ([, cause]) => new ConnectionClosedError(cause)],
  [/^server_error:(.*)$/s, ([, code]) => new ServerEnvelopeError(code)],
  [/^reconnect_required$/, () => new ReconnectRequiredError()],
  [/^server_identity_changed:(pin_mismatch|identity_sig_invalid):([0-9a-f]{64})?:(?:([0-9a-f]{64}):([0-9a-f]{64}):(\d+))?$/,
    ([, reason, presented, previous, next, until]) => new ServerIdentityChangedError(
      reason,
      presented === undefined ? undefined : Buffer.from(presented, 'hex'),
      previous === undefined ? undefined : {
        previousPin: Buffer.from(previous, 'hex'),
        newPin: Buffer.from(next, 'hex'),
        transitionUntilNs: BigInt(until),
      })],
  [/^request_timeout:(.*)$/s, ([, message]) => new RequestTimeoutError(message)],
  [/^connect_timeout:(.*)$/s, ([, message]) => new ConnectTimeoutError('connect', message)],
  [/^handshake_timeout:(.*)$/s, ([, message]) => new ConnectTimeoutError('handshake', message)],
  [/^outcome_unknown:(.*)$/s, ([, message]) => Object.assign(new Error(message), { unknownOutcome: true })],
  [/^rest_status:(\d+)$/, ([, status]) => new RestHttpError(Number(status))],
  [/^rest_unknown_outcome:(.*)$/s, ([, detail]) => new RestUnknownOutcomeError(detail)],
];

function typedError(error) {
  if (!(error instanceof Error)) return error;
  for (const [pattern, build] of REASONS) {
    const match = pattern.exec(error.message);
    if (match !== null) return build(match);
  }
  return error;
}

async function typed(pending) {
  try {
    return await pending;
  } catch (error) {
    throw typedError(error);
  }
}

/** A call that may be repeated: a lost reply leaves nothing unknown. */
async function repeatable(pending) {
  try {
    return await typed(pending);
  } catch (error) {
    if (error?.unknownOutcome === true) error.unknownOutcome = false;
    throw error;
  }
}

module.exports = {
  errorClasses: {
    UnknownServerError,
    PasswordChangedError,
    ConnectionClosedError,
    ServerEnvelopeError,
    ReconnectRequiredError,
    ServerIdentityChangedError,
    RequestTimeoutError,
    ConnectTimeoutError,
    RestHttpError,
    RestUnknownOutcomeError,
  },
  repeatable,
  typed,
  typedError,
};
