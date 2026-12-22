'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const Module = require('node:module');
const codec = require('@msgpack/msgpack');
const { encode } = codec;
let decodedInputs = [];

// These are codec-boundary responses, not examples of query construction.
// `execute` is covered by execute.test.js.
let response;
let nativeCalls = [];
let nativeFailure;
let restFailure;
const restSession = {
  async ping() { if (restFailure) throw new Error(restFailure); },
};
class NativeClient {
  static async connectWs(o) { nativeCalls.push(['connectWs', o]); return new NativeClient(); }
  static async connectPlain(o) {
    nativeCalls.push(['connectPlain', o]);
    if (nativeFailure) throw new Error(nativeFailure);
    return new NativeClient();
  }
  static async connectLocal(o) { nativeCalls.push(['connectLocal', o]); return new NativeClient(); }
  static async connectWsBrowser(o) { nativeCalls.push(['connectWsBrowser', o]); return new NativeClient(); }
  static async connectKey(o) { nativeCalls.push(['connectKey', o]); return new NativeClient(); }
  static async connectKeyWs(o) { nativeCalls.push(['connectKeyWs', o]); return new NativeClient(); }
  static async connectKeyPlain(o) { nativeCalls.push(['connectKeyPlain', o]); return new NativeClient(); }
  static async connectKeyLocal(o) { nativeCalls.push(['connectKeyLocal', o]); return new NativeClient(); }
  async reconnect(o) { nativeCalls.push(['reconnect', o]); return new NativeClient(); }
  async reconnectWs(o) { nativeCalls.push(['reconnectWs', o]); return new NativeClient(); }
  async reconnectPlain(o) { nativeCalls.push(['reconnectPlain', o]); return new NativeClient(); }
  async reconnectLocal(o) { nativeCalls.push(['reconnectLocal', o]); return new NativeClient(); }
  async createScramUser() { return response; }
  async repl() { return response; }
  async setReplicator() { return response; }
  async logout(...args) { nativeCalls.push(['logout', args]); return response; }
  async kickSessions(...args) { nativeCalls.push(['kickSessions', args]); return response; }
  async ping() { if (nativeFailure) throw new Error(nativeFailure); }
  async openRestSession(...args) { nativeCalls.push(['openRestSession', ...args]); return restSession; }
  async changePassword(...args) { nativeCalls.push(['changePassword', args]); return response; }
}

const load = Module._load;
let wrapper;
try {
  Module._load = function (request, parent, isMain) {
    if (request === '../native/index.js') return {
      ShamirClient: NativeClient,
    };
    if (request === '@msgpack/msgpack') return {
      ...codec,
      decode(input, options) { decodedInputs.push(input); return codec.decode(input, options); },
    };
    return load.call(this, request, parent, isMain);
  };
  wrapper = require('../../js/wrapper.js');
} finally {
  Module._load = load;
}

test('raw user ID colliding with a kind-only error is returned unchanged', async () => {
  response = Buffer.from([0x82, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5, 0x65,
    0x72, 0x72, 0x6f, 0x72, 0xa1, 0x78, 0xa1, 0x79]);
  assert.strictEqual(await new wrapper.ShamirClient().createScramUser('u', 'p', []), response);
});

test('raw response methods preserve successes and throw typed errors', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ repl_kind: 'events', events: new Uint8Array([1, 2]) }));
  assert.strictEqual(await client.repl(Buffer.alloc(0)), response);
  const truncated = Buffer.from([0x83, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5,
    0x65, 0x72, 0x72, 0x6f, 0x72]);
  response = truncated;
  assert.strictEqual(await client.repl(Buffer.alloc(0)), truncated);
  response = errorBuf(10, { 2: 3 });
  for (const call of [() => client.repl(Buffer.alloc(0)),
    () => client.createScramUser('u', 'p', []), () => client.setReplicator('u', true)]) {
    await assert.rejects(call, error => error instanceof wrapper.ShamirDbError &&
      error.code === 'internal' && error.detail === ' repo=3' && !error.retryable);
  }
});

test('raw successes are not decoded', async () => {
  const client = new wrapper.ShamirClient();
  decodedInputs = [];
  response = Buffer.from(encode({ repl_kind: 'events', events: new Uint8Array([1, 2]) }));
  assert.strictEqual(await client.repl(Buffer.alloc(0)), response);
  response = Buffer.alloc(16, 7);
  assert.strictEqual(await client.createScramUser('u', 'p', []), response);
  assert.equal(decodedInputs.length, 0);
});

const SECRET = 'S3CR3T-distinct-value';
const SECRET_BYTES = Buffer.from(SECRET);
const PIN = Buffer.alloc(32, 1);
// 32-byte seed that spells the secret marker, so a leak is recognisable.
const SEED = Buffer.concat([SECRET_BYTES, Buffer.alloc(32 - SECRET_BYTES.length, 7)]);
const KEY = { username: 'u', kid: 'k', privateKey: SEED, trustedPin: PIN };
// DbResponse::Error with numeric-key markers: {14: {0: faultCode, ...}}, as the Rust encoder emits them.
const errorBuf = (code, extra = {}) => {
  const members = { 0: code, ...extra };
  const faultKeys = Object.keys(members).sort((a, b) => a - b);
  const fault = Buffer.concat(faultKeys.map(k =>
    Buffer.from([Number(k), members[k]])));
  return Buffer.concat([Buffer.from([0x81, 0x0e, 0x80 + faultKeys.length]), fault]);
};
test('a nesting refusal keeps its limit and is not retryable', async () => {
  response = errorBuf(85, { 9: 64 });
  await assert.rejects(() => new wrapper.ShamirClient().repl(Buffer.alloc(0)), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'nesting_too_deep' &&
    error.retryable === false && error.detail.includes('limit=64'));
});
test('new statics return wrapped instances and forward options', async () => {
  const opts = {
    connectWs: { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET },
    connectPlain: { host: '127.0.0.1', port: 1, username: 'u', password: SECRET },
    connectLocal: { addr: '/tmp/s', username: 'u', password: SECRET },
    connectWsBrowser: { host: 'h', port: 1, serverName: 's', origin: 'https://app.test', username: 'u', password: SECRET },
    connectKey: { ...KEY, host: 'h', port: 1, serverName: 's', authority: 'h:1' },
    connectKeyWs: { ...KEY, host: 'h', port: 1, serverName: 's', authority: 'h:1' },
    connectKeyPlain: { ...KEY, host: '127.0.0.1', port: 1 },
    connectKeyLocal: { ...KEY, addr: '/tmp/s' },
  };
  for (const [name, o] of Object.entries(opts)) {
    nativeCalls = [];
    const client = await wrapper.ShamirClient[name](o);
    assert.ok(client instanceof wrapper.ShamirClient, name);
    assert.deepEqual(nativeCalls.map(c => c[0]), [name]);
    assert.strictEqual(nativeCalls[0][1], o);
  }
});

test('validation rejects with TypeError, leaks no secret, skips native', async () => {
  const cases = [
    ['connectKey', { ...KEY, privateKey: SECRET_BYTES, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKey', { ...KEY, privateKey: SECRET, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKey', { ...KEY, trustedPin: undefined, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKeyWs', { ...KEY, host: 'h', port: 1, serverName: 's', authority: 5 }],
    ['connectKeyWs', { ...KEY, host: 'h', port: 1, authority: 'h:1' }],
    ['connectKeyPlain', { ...KEY, kid: 5, host: 'h', port: 1, authority: 'h:1' }],
    ['connectKeyLocal', { ...KEY, addr: 5 }],
    ['connectKeyLocal', { ...KEY, addr: '/tmp/s', authority: 5 }],
    ['connectPlain', { host: '127.0.0.1', port: 1, username: 'u', password: 5 }],
    ['connectPlain', { host: '127.0.0.1', port: 1, username: 'u', password: SECRET, trustedPin: SECRET_BYTES }],
    ['connectLocal', { addr: 5, username: 'u', password: SECRET }],
    ['connectWs', null],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET }],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', origin: 42, username: 'u', password: SECRET }],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', origin: 'https://app.test', username: 'u', password: SECRET, caPem: 7 }],
  ];
  for (const [name, o] of cases) {
    nativeCalls = [];
    await assert.rejects(() => wrapper.ShamirClient[name](o), error => {
      assert.ok(error instanceof TypeError);
      assert.ok(!error.message.includes(SECRET));
      return true;
    });
    assert.equal(nativeCalls.length, 0);
  }
  await assert.rejects(() => wrapper.ShamirClient.connectKey(
    { ...KEY, privateKey: Buffer.alloc(31), host: 'h', port: 1, serverName: 's', authority: 'h:1' }),
  { message: 'privateKey must be 32 bytes' });
  await assert.rejects(() => wrapper.ShamirClient.connectKeyLocal(
    { ...KEY, trustedPin: Buffer.alloc(31), addr: '/tmp/s' }),
  { message: 'trustedPin must be 32 bytes' });
  await assert.rejects(() => wrapper.ShamirClient.connectWsBrowser(
    { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET }),
  { message: 'origin must be a string' });
});

test('reconnect methods validate, forward options and return wrapped instances', async () => {
  const good = {
    reconnect: { host: 'h', port: 1, serverName: 's' },
    reconnectWs: { host: 'h', port: 1, serverName: 's' },
    reconnectPlain: { host: '127.0.0.1', port: 1 },
    reconnectLocal: { addr: '/tmp/s' },
  };
  const client = await wrapper.ShamirClient.connectKeyLocal({ ...KEY, addr: '/tmp/s' });
  for (const [name, o] of Object.entries(good)) {
    nativeCalls = [];
    const next = await client[name](o);
    assert.ok(next instanceof wrapper.ShamirClient, name);
    assert.notStrictEqual(next, client);
    assert.deepEqual(nativeCalls, [[name, o]]);
  }
  const bad = [
    ['reconnect', null],
    ['reconnect', { host: 'h', port: 1 }],
    ['reconnectWs', { host: 'h', port: '1', serverName: 's' }],
    ['reconnectPlain', { host: 5, port: 1 }],
    ['reconnectLocal', {}],
  ];
  for (const [name, o] of bad) {
    nativeCalls = [];
    await assert.rejects(() => client[name](o), TypeError);
    assert.equal(nativeCalls.length, 0);
  }
});

test('the ticket API is gone', () => {
  for (const name of ['resume', 'resumeWs', 'resumeWsBrowser', 'resumePlain', 'resumeLocal']) {
    assert.equal(wrapper.ShamirClient[name], undefined, name);
  }
  assert.equal(wrapper.ShamirClient.prototype.resumptionTicket, undefined);
});

test('exports are the wrapped classes and functions', () => {
  assert.ok(wrapper.ShamirClient.prototype instanceof NativeClient);
  assert.notEqual(wrapper.ShamirClient, NativeClient);
});

test('changePassword sends nothing without an explicit key choice', async () => {
  const client = new wrapper.ShamirClient();
  for (const args of [
    [SECRET, SECRET], [SECRET, SECRET, undefined], [SECRET, SECRET, 'keep'],
    [SECRET, SECRET, 'KEEP_ACTIVE'], [5, SECRET, 'keep_active'], [SECRET, 5, 'revoke_all'],
  ]) {
    nativeCalls = [];
    await assert.rejects(() => client.changePassword(...args), error => {
      assert.ok(error instanceof TypeError);
      assert.ok(!error.message.includes(SECRET));
      return true;
    });
    assert.equal(nativeCalls.length, 0);
  }
  await assert.rejects(() => client.changePassword('o', 'n'), /keep_active.*revoke_all/);
});

test('changePassword forwards the choice and throws the server refusal', async () => {
  const client = new wrapper.ShamirClient();
  for (const choice of ['keep_active', 'revoke_all']) {
    nativeCalls = [];
    response = Buffer.from([0x15]);
    assert.equal(await client.changePassword('old', 'new', choice), undefined);
    assert.deepEqual(nativeCalls, [['changePassword', ['old', 'new', choice]]]);
  }
  response = errorBuf(3);
  await assert.rejects(() => client.changePassword('old', 'new', 'keep_active'), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'access_denied');
});

test('unknown server and changed password are typed errors', async () => {
  const pin = Buffer.alloc(32, 0xab);
  const options = { host: '127.0.0.1', port: 1, username: 'u', password: SECRET };
  try {
    nativeFailure = `unknown_server:${pin.toString('hex')}`;
    await assert.rejects(() => wrapper.ShamirClient.connectPlain(options), error =>
      error instanceof wrapper.UnknownServerError && error.code === 'unknown_server' &&
      error.presentedPin.equals(pin));
    nativeFailure = 'password_changed';
    await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
      error instanceof wrapper.PasswordChangedError && error.code === 'password_changed');
    nativeFailure = 'connection refused';
    await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
      error.constructor === Error && error.message === 'connection refused');
  } finally {
    nativeFailure = undefined;
  }
});

test('logout forwards the choice and resolves to the ended count', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ 32: { 0: 3 } }));
  for (const [options, expected] of [[undefined, false], [{ otherSessions: true }, true]]) {
    nativeCalls = [];
    assert.equal(await client.logout(options), 3);
    assert.deepEqual(nativeCalls, [['logout', [expected]]]);
  }
  nativeCalls = [];
  await assert.rejects(() => client.logout({ otherSessions: 'yes' }), TypeError);
  assert.equal(nativeCalls.length, 0);
});

test('kickSessions sends the handle as a bigint and throws the server refusal', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ 32: { 0: 1 } }));
  nativeCalls = [];
  assert.equal(await client.kickSessions('bob'), 1);
  assert.equal(await client.kickSessions('bob', 7), 1);
  assert.equal(await client.kickSessions('bob', (1n << 64n) - 1n), 1);
  assert.deepEqual(nativeCalls, [
    ['kickSessions', ['bob', undefined]],
    ['kickSessions', ['bob', 7n]],
    ['kickSessions', ['bob', (1n << 64n) - 1n]],
  ]);
  nativeCalls = [];
  for (const bad of [-1, 1n << 64n, 1.5, '7']) {
    await assert.rejects(() => client.kickSessions('bob', bad));
  }
  assert.equal(nativeCalls.length, 0);
  response = errorBuf(79);
  await assert.rejects(() => client.kickSessions('bob'), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'permission_denied');
});

test('openRestSession wraps the native session and types its failures', async () => {
  const client = await wrapper.ShamirClient.connectPlain(
    { host: '127.0.0.1', port: 1, username: 'u', password: 'p' });
  nativeCalls = [];
  const rest = await client.openRestSession('localhost:8443');
  assert.deepStrictEqual(nativeCalls, [['openRestSession', 'localhost:8443', undefined]]);
  await rest.ping();
  restFailure = 'rest_status:429';
  await assert.rejects(rest.ping(), error => error instanceof wrapper.RestHttpError &&
    error.status === 429 && error.retryable);
  restFailure = 'rest_unknown_outcome:reply lost';
  await assert.rejects(rest.ping(), error =>
    error instanceof wrapper.RestUnknownOutcomeError && !error.retryable);
  restFailure = undefined;
});
