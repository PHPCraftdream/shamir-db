'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const Module = require('node:module');
const codec = require('@msgpack/msgpack');
const { encode } = codec;
let decodedInputs = [];

// These are codec-boundary responses, not examples of query construction.
let response;
let requestBytes;
let nativeCalls = [];
let nativeFailure;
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
  async execute(db, bytes) { requestBytes = bytes; return response; }
  async ping() { if (nativeFailure) throw new Error(nativeFailure); }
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

test('raw successes are not decoded and execute decodes the original Buffer', async () => {
  const client = new wrapper.ShamirClient();
  decodedInputs = [];
  response = Buffer.from(encode({ repl_kind: 'events', events: new Uint8Array([1, 2]) }));
  assert.strictEqual(await client.repl(Buffer.alloc(0)), response);
  response = Buffer.alloc(16, 7);
  assert.strictEqual(await client.createScramUser('u', 'p', []), response);
  assert.equal(decodedInputs.length, 0);
  response = Buffer.from(encode({ result: 3 }));
  await client.execute('db', {});
  assert.strictEqual(decodedInputs[0], response);
});

test('independent int64 and uint64 fixtures round trip without rounding', async () => {
  const client = new wrapper.ShamirClient();
  const fixtures = [
    ['d3 00 20 00 00 00 00 00 01', 9007199254740993n],
    ['d3 ff df ff ff ff ff ff ff', -9007199254740993n],
    ['d3 80 00 00 00 00 00 00 00', -(1n << 63n)],
    ['d3 7f ff ff ff ff ff ff ff', (1n << 63n) - 1n],
    ['d3 00 00 00 00 00 00 00 00', 0],
    ['cf 00 00 00 00 00 00 00 00', 0],
    ['cf 00 1f ff ff ff ff ff ff', Number.MAX_SAFE_INTEGER],
    ['d3 ff e0 00 00 00 00 00 01', Number.MIN_SAFE_INTEGER],
    ['cf 80 00 00 00 00 00 00 00', 1n << 63n],
    ['cf ff ff ff ff ff ff ff ff', (1n << 64n) - 1n],
    ['d3 ff ff ff ff ff ff ff ff', -1],
  ];
  for (const [hex, expected] of fixtures) {
    response = Buffer.from(hex.replaceAll(' ', ''), 'hex');
    const decoded = await client.execute('db', {});
    assert.equal(decoded, expected);
    await client.execute('db', BigInt(expected));
    assert.equal(codec.decode(requestBytes, { useBigInt64: true }), BigInt(expected));
  }
});

test('wide safe numbers use integer markers; nested binary and floats survive', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from('81a17694cf0000000100000000d3ffffffff7fffffffc402cfffcb3ff8000000000000', 'hex');
  const nested = await client.execute('db', {});
  assert.deepEqual(nested.v.slice(0, 2), [4294967296, -2147483649]);
  assert.deepEqual([...nested.v[2]], [0xcf, 0xff]);
  assert.equal(nested.v[3], 1.5);
  response = Buffer.from([0xc0]);
  await client.execute('db', [4294967296, -2147483649, 1.5, 'x', new Uint8Array([0xcf, 0xff]), Buffer.from([0xd3, 0])]);
  assert.equal(requestBytes[1], 0xcf);
  assert.equal(requestBytes[10], 0xd3);
  const decoded = codec.decode(requestBytes, { useBigInt64: true });
  assert.deepEqual(decoded.slice(0, 4), [4294967296n, -2147483649n, 1.5, 'x']);
  assert.deepEqual([...decoded[4]], [0xcf, 0xff]);
  assert.deepEqual([...decoded[5]], [0xd3, 0]);
});

test('unsafe Numbers and out-of-range BigInts are rejected before native execute', async () => {
  const client = new wrapper.ShamirClient();
  for (const value of [Number.MAX_SAFE_INTEGER + 1, Number.MIN_SAFE_INTEGER - 1,
    -(1n << 63n) - 1n, 1n << 64n]) {
    requestBytes = undefined;
    await assert.rejects(() => client.execute('db', { nested: [value] }), RangeError);
    assert.equal(requestBytes, undefined);
  }
});

test('documented actual TS builder executes through the Node wrapper', async () => {
  response = Buffer.from('81a27631cf0020000000000001', 'hex');
  const example = require('../../node_modules/.builder-test/shamir-client-node/src/tests/builder-example.js');
  const result = await example.builderExample(new wrapper.ShamirClient());
  assert.deepEqual(result, { v1: 9007199254740993n });
  const sent = codec.decode(requestBytes, { useBigInt64: true });
  assert.equal(sent.id, 'rw');
  assert.equal(sent.queries.rd.from, 'items');
  assert.equal(sent.queries.rd.temporal.at.version, 4294967296n);
  assert.notEqual(requestBytes.indexOf(Buffer.from('cf0000000100000000', 'hex')), -1);
});

test('execute preserves the captured named FFI response Buffer and request shape', async () => {
  const client = new wrapper.ShamirClient();
  const capturedNamedResponse = Buffer.from(
    '84a26964a171a7726573756c747381a4726f777381a77265636f7264739182a2696429a56c6162656ca66c6567616379ae657865637574696f6e5f706c616e9191a4726f7773d911657865637574696f6e5f74696d655f757307',
    'hex',
  );
  response = capturedNamedResponse;
  decodedInputs = [];
  const batch = { id: 'q', queries: { rows: { from: 'items' } } };
  const decoded = await client.execute('db', batch);
  assert.ok(Buffer.isBuffer(requestBytes), 'execute crosses the native boundary as a Buffer');
  assert.deepEqual(codec.decode(requestBytes), batch, 'the FFI Buffer retains named request fields');
  assert.equal(
    decodedInputs.at(-1),
    capturedNamedResponse,
    'execute decodes the same named reply Buffer',
  );
  assert.deepEqual(decoded, {
    id: 'q',
    results: { rows: { records: [{ id: 41, label: 'legacy' }] } },
    execution_plan: [['rows']],
    execution_time_us: 7,
  });
  assert.strictEqual(response, capturedNamedResponse, 'named legacy response bytes are unchanged');
});

test('execute decodes typed errors and ordinary success', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ result: 3 }));
  assert.deepEqual(await client.execute('db', {}), { result: 3 });
  response = Buffer.from(encode({ 14: { 0: 6 } }));
  await assert.rejects(() => client.execute('db', {}), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'validation');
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
