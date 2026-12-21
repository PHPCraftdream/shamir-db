/**
 * Typed request builders + validation for auth-key administration. Mirrors
 * `crates/query/shamir-query-builder/src/wire/admin/auth_key/*.rs` (DbRequest
 * ids 28-31, DTOs in
 * `crates/query/shamir-query-types/src/security/auth/auth_key/`).
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  AddAuthKeyOp,
  AuthKeyAddOptions,
  AuthKeyAlgorithm,
  AuthKeyEnrollmentOptions,
  AuthKeyListOptions,
  AuthKeyRevokeOptions,
  BeginAuthKeyEnrollmentOp,
  ListAuthKeysOp,
  RevokeAuthKeyOp,
} from './model.js';
import {
  AUTH_KEY_ALGORITHM_ED25519,
  ED25519_PUBLIC_KEY_BYTES,
  ED25519_SIGNATURE_BYTES,
  MAX_AUTH_KEY_KID_BYTES,
  MAX_AUTH_KEY_LABEL_BYTES,
} from './model.js';

const encoder = new TextEncoder();

function optionsOf(value: unknown, allowed: readonly string[], what: string): Record<string, unknown> {
  if (value === undefined) return {};
  if (
    typeof value !== 'object' || value === null || Array.isArray(value)
    || Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null
  ) {
    throw new TypeError(`${what} options must be an object`);
  }
  const record = value as Record<string, unknown>;
  for (const key of Object.keys(record)) {
    if (!allowed.includes(key)) throw new TypeError(`unknown ${what} option "${key}"`);
  }
  return record;
}

function forUserOf(options: Record<string, unknown>): string | null {
  const value = options['forUser'];
  if (value === undefined) return null;
  if (typeof value !== 'string') throw new TypeError('forUser option must be a string');
  return value;
}

function bytesOf(value: unknown, what: string): Uint8Array {
  if (!(value instanceof Uint8Array)) throw new TypeError(`${what} must be Uint8Array bytes`);
  return value;
}

function labelOf(value: unknown): string {
  if (typeof value !== 'string') throw new TypeError('label must be a string');
  if (encoder.encode(value).length > MAX_AUTH_KEY_LABEL_BYTES) {
    throw new RangeError('auth key label exceeds 128 UTF-8 bytes');
  }
  if (/[\u0000-\u001f\u007f-\u009f]/.test(value)) {
    throw new RangeError('auth key label must not contain control characters');
  }
  return value;
}

function kidOf(value: unknown): string {
  if (typeof value !== 'string') throw new TypeError('kid must be a string');
  const length = encoder.encode(value).length;
  if (length < 1 || length > MAX_AUTH_KEY_KID_BYTES || !/^[A-Za-z0-9_-]+$/.test(value)) {
    throw new RangeError('auth key kid must be 1-64 bytes of [A-Za-z0-9_-]');
  }
  return value;
}

function challengeIdOf(value: unknown): string {
  if (typeof value !== 'string') throw new TypeError('challenge_id must be a string');
  return value;
}

function algorithmOf(value: unknown): AuthKeyAlgorithm {
  if (value === undefined) return AUTH_KEY_ALGORITHM_ED25519;
  if (value !== AUTH_KEY_ALGORITHM_ED25519) throw new TypeError('algorithm must be "ed25519"');
  return value;
}

/** Client-side key-length check (builders accept any length; DTO is Vec<u8>). */
export function assertEd25519PublicKey(publicKey: Uint8Array): void {
  if (publicKey.length !== ED25519_PUBLIC_KEY_BYTES) {
    throw new RangeError(`Ed25519 public key must be exactly 32 bytes, got ${publicKey.length}`);
  }
}

/** Client-side signature-length check. */
export function assertEd25519Signature(signature: Uint8Array): void {
  if (signature.length !== ED25519_SIGNATURE_BYTES) {
    throw new RangeError(`Ed25519 signature must be exactly 64 bytes, got ${signature.length}`);
  }
}

/** List the authenticated principal's auth keys (DbRequest id 28). */
export function listAuthKeys(options?: AuthKeyListOptions): ListAuthKeysOp {
  const opts = optionsOf(options, ['forUser'], 'listAuthKeys');
  return { op: 'list_auth_keys', for_user: forUserOf(opts) };
}

/** Begin enrollment: server issues a challenge to be signed (DbRequest id 29). */
export function beginAuthKeyEnrollment(
  publicKey: Uint8Array,
  label: string,
  options?: AuthKeyEnrollmentOptions,
): BeginAuthKeyEnrollmentOp {
  const opts = optionsOf(options, ['forUser', 'algorithm'], 'beginAuthKeyEnrollment');
  return {
    op: 'begin_auth_key_enrollment',
    for_user: forUserOf(opts),
    algorithm: algorithmOf(opts['algorithm']),
    public_key: bytesOf(publicKey, 'public_key'),
    label: labelOf(label),
  };
}

/** Complete enrollment with the challenge signature (DbRequest id 30). */
export function addAuthKey(
  challengeId: string,
  publicKey: Uint8Array,
  signature: Uint8Array,
  options?: AuthKeyAddOptions,
): AddAuthKeyOp {
  const opts = optionsOf(options, ['forUser'], 'addAuthKey');
  return {
    op: 'add_auth_key',
    for_user: forUserOf(opts),
    challenge_id: challengeIdOf(challengeId),
    public_key: bytesOf(publicKey, 'public_key'),
    signature: bytesOf(signature, 'signature'),
  };
}

/** Revoke an auth key by id (DbRequest id 31). */
export function revokeAuthKey(kid: string, options?: AuthKeyRevokeOptions): RevokeAuthKeyOp {
  const opts = optionsOf(options, ['forUser'], 'revokeAuthKey');
  return { op: 'revoke_auth_key', for_user: forUserOf(opts), kid: kidOf(kid) };
}
