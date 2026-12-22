'use strict';

// `execute` over a fake native that speaks only the numeric wire: no server, no
// native build. Request and reply bytes are shared with golden_wire.rs.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const Module = require('node:module');
const { decode, encode } = require('@msgpack/msgpack');

function golden(file) {
  const lines = fs.readFileSync(path.join(__dirname, 'golden', file), 'utf8').split('\n');
  return new Map(lines.filter(line => line !== '' && !line.startsWith('#')).map(line => {
    const [name, hex] = line.trim().split(' ');
    return [name, Buffer.from(hex, 'hex')];
  }));
}
const requests = golden('requests.txt');
const replies = golden('replies.txt');

/** Refuses the named form: every map key is an integer or a binary field id. */
function assertNumericKeys(bytes) {
  decode(bytes, {
    useBigInt64: true,
    mapKeyConverter: key => {
      if (typeof key === 'number' || typeof key === 'bigint') return String(key);
      if (key instanceof Uint8Array && [1, 2, 4, 8].includes(key.length)) {
        return `bin${Buffer.from(key).toString('hex')}`;
      }
      throw new Error(`non-integer map key in a numeric request: ${String(key)}`);
    },
  });
}

// `DbResponse::Error` with a bare code.
const faultReply = code => Buffer.from([0x81, 0x0e, 0x81, 0x00, code]);

let script = [];
let sent = [];
let restFailure;
class NativeClient {
  static async connect() { return new NativeClient(); }
  async reconnect() { return new NativeClient(); }
  async openRestSession() {
    return {
      execute: async (db, bytes) => {
        if (restFailure) throw new Error(restFailure);
        // The native method: `this` is wrapped, its `execute` takes objects.
        return NativeClient.prototype.execute.call(this, db, bytes);
      },
    };
  }
  async execute(db, bytes) {
    assertNumericKeys(bytes);
    sent.push({ db, bytes });
    const next = script.shift();
    assert.ok(next !== undefined, 'unexpected native execute');
    return Buffer.from(typeof next === 'string' ? replies.get(next) : next);
  }
}

const load = Module._load;
let wrapper;
try {
  Module._load = function (request, parent, isMain) {
    if (request === '../native/index.js') return { ShamirClient: NativeClient };
    return load.call(this, request, parent, isMain);
  };
  wrapper = require('../../js/wrapper.js');
} finally {
  Module._load = load;
}

function start(...names) {
  script = names;
  sent = [];
  return new wrapper.ShamirClient();
}

const builders = () => import('@shamir/client');
const hex = name => requests.get(name).toString('hex');
const ID1 = '8C2kCzsB2fJy9MiZos1mS';
const ID2 = 'FP4VQzjM4KcwHiS8cj2Xs';
const MIN_I64 = -(1n << 63n);
const MAX_U64 = (1n << 64n) - 1n;

test('the fake native refuses a named batch', () => {
  assert.throws(() => assertNumericKeys(encode({ id: 'q', queries: {} })), /non-integer map key/);
});

test('the documented quick start lowers to the committed request bytes', async () => {
  const { Batch, ddl, write, Query, filter } = await builders();
  const client = start('ack', 'ack', 'dump_empty', 'touch', 'ack', 'quickstart_row');

  await client.execute('default', Batch.create('mk').add('mk', ddl.createDb('shop')).build());
  await client.execute('shop', Batch.create('t')
    .add('mr', ddl.createRepo('main'))
    .add('tb', ddl.createTable('items', { repo: 'main' }))
    .build());
  await client.execute('shop', Batch.create('w')
    .add('w', write.upsert('items', { id: 'a' }, { id: 'a', qty: 1 }))
    .build());
  const resp = await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());

  assert.deepEqual(sent.map(s => s.db), ['default', 'shop', 'shop', 'shop', 'shop', 'shop']);
  assert.deepEqual(
    sent.map(s => s.bytes.toString('hex')),
    ['mk', 't', 'dump', 'touch', 'w', 'r'].map(hex),
  );
  assert.equal(resp.id, 'r');
  assert.deepStrictEqual(resp.results.r.records, [{ _id: ID1, id: 'a', qty: 1 }]);
});

test('replies come back with names: rows with ids, projection, grant', async () => {
  const { Batch, Query } = await builders();
  const client = start('dump_named', 'read');
  const resp = await client.execute('shop', Batch.create('read')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' })
    .build());

  const [{ blob, ...row }] = resp.results.rows.records;
  assert.deepStrictEqual(row, {
    _id: ID1,
    id: 'a',
    min: MIN_I64,
    max: MAX_U64,
    odd: 9007199254740993n,
    ratio: 1.5,
    wide: 4294967296,
  });
  assert.ok(blob instanceof Uint8Array);
  assert.deepStrictEqual(Array.from(blob), [1, 2, 3]);
  assert.deepStrictEqual(resp.results.pick.records, [{ _id: ID2, id: 'a', max: MAX_U64 }]);
  assert.deepStrictEqual(resp.results.sub.records, []);
  assert.deepStrictEqual(resp.results.sub.value, {
    subscriptionGrant: true,
    sourcesCount: 1,
    sub: 7,
  });
  assert.deepStrictEqual(resp.execution_plan, [['rows', 'pick', 'sub']]);
  assert.equal(resp.execution_time_us, 5);
});

test('the documented TS builder example runs through the wrapper', async () => {
  const example = require('../../node_modules/.builder-test/shamir-client-node/src/tests/builder-example.js');
  // The rows come first: their field ids make the client ask for the dictionary.
  const client = start('quickstart_row', 'dump_named');
  const result = await example.builderExample(client);
  assert.deepStrictEqual(result.results.rd.records, [{ _id: ID1, id: 'a', min: 1 }]);
});

test('a fault reply is thrown as the ShamirDbError of this package', async () => {
  const { Batch, Query } = await builders();
  const client = start('fault');
  await assert.rejects(
    () => client.execute('shop', Batch.create('f').add('r', Query.from('items')).build()),
    error => error instanceof wrapper.ShamirDbError && error.code === 'validation' &&
      error.detail === ' row=2' && !error.retryable,
  );
});

test('a batch the lowering refuses is a validation ShamirDbError of this package', async () => {
  const { Query, filter } = await builders();
  const client = start('dump_named');
  // Joined by hand: `Batch.build` would refuse this reference itself.
  const where = filter.eq('id', filter.queryRef('gone', '[0].id'));
  const batch = { id: 'bad-ref', queries: { r: Query.from('items').where(where).build() } };
  await assert.rejects(
    () => client.execute('shop', batch),
    error => error instanceof wrapper.ShamirDbError && error.code === 'validation' &&
      /unknown alias/.test(error.message),
  );
  assert.equal(sent.length, 1);
});

test('a refused stale dictionary is learned again and the batch sent once more', async () => {
  const { Batch, Query, filter } = await builders();
  const client = start('dump_named', faultReply(2), 'dump_named', 'quickstart_row');
  const resp = await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());
  assert.equal(sent.length, 4);
  assert.equal(resp.results.r.records.length, 1);
});

test('a read of a never-written field needs no write access', async () => {
  const { Batch, Query, filter } = await builders();
  const client = start('dump_empty', faultReply(3), 'ack');
  await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());
  assert.equal(sent.length, 3);
});

test('each client instance has one dictionary cache; a reconnected one starts anew', async () => {
  const { Batch, Query, filter } = await builders();
  const batch = Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build();
  const client = start('dump_named', 'quickstart_row', 'quickstart_row', 'dump_named', 'quickstart_row');
  await client.execute('shop', batch);
  await client.execute('shop', batch);
  assert.equal(sent.length, 3);
  const next = await client.reconnect({ host: 'h', port: 1, serverName: 's' });
  await next.execute('shop', batch);
  assert.equal(sent.length, 5);
});

test('a REST session takes the batches execute takes and types its failures', async () => {
  const { Batch, Query, filter } = await builders();
  const batch = Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build();
  const client = start('dump_named', 'quickstart_row');
  const rest = await client.openRestSession('localhost:8443');
  const reply = await rest.execute('shop', batch);
  assert.equal(sent.length, 2);
  assert.deepStrictEqual(reply.results.r.records, [{ _id: ID1, id: 'a', min: 1 }]);

  restFailure = 'rest_status:403';
  await assert.rejects(rest.execute('shop', batch),
    error => error instanceof wrapper.RestHttpError && error.status === 403);
  restFailure = 'rest_unknown_outcome:reply lost';
  await assert.rejects(rest.execute('shop', batch),
    error => error instanceof wrapper.RestUnknownOutcomeError);
  restFailure = undefined;
});

test('integers and binary are sent exactly, as they were at the call', async () => {
  const { Batch, write } = await builders();
  const client = start('dump_named', 'ack');
  const blob = Buffer.from([1, 2, 3]);
  const value = { id: 'a', min: MIN_I64, max: MAX_U64, blob, wide: 4294967296 };
  const pending = client.execute('shop', Batch.create('w')
    .add('w', write.upsert('items', { id: 'a' }, value))
    .build());
  blob.fill(9);
  value.min = 0;
  await pending;
  const bytes = sent[1].bytes.toString('hex');
  for (const expected of ['d38000000000000000', 'cfffffffffffffffff', 'c403010203', 'cf0000000100000000']) {
    assert.ok(bytes.includes(expected), expected);
  }
});

test('integers the wire cannot carry are refused before anything is sent', async () => {
  const { Batch, write } = await builders();
  for (const bad of [Number.MAX_SAFE_INTEGER + 1, Number.MIN_SAFE_INTEGER - 1, MIN_I64 - 1n, MAX_U64 + 1n]) {
    const client = start();
    const batch = Batch.create('w')
      .add('w', write.upsert('items', { id: 'a' }, { nested: [bad] }))
      .build();
    await assert.rejects(() => client.execute('shop', batch), RangeError);
    assert.equal(sent.length, 0);
  }
});

test('the peer version is the version of the TypeScript package', () => {
  assert.equal(
    require('../../package.json').peerDependencies['@shamir/client'],
    require('../../../shamir-client-ts/package.json').version,
  );
});

test('without @shamir/client the package works and execute says what to install', async () => {
  // A directory tree that holds only what the Node tarball brings.
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-no-peer-'));
  const write = (file, text) => {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.writeFileSync(path.join(root, file), text);
  };
  try {
    for (const file of ['js/wrapper.js', 'package.json']) {
      write(file, fs.readFileSync(path.join(__dirname, '../..', file)));
    }
    write('native/index.js', 'exports.ShamirClient = class {\n  async ping() {}\n' +
      "  async execute() { throw new Error('nothing may be sent'); }\n};\n");
    write('node_modules/@msgpack/msgpack/index.js',
      `module.exports = require(${JSON.stringify(require.resolve('@msgpack/msgpack'))});\n`);
    const bare = require(path.join(root, 'js/wrapper.js'));
    const client = new bare.ShamirClient();
    await client.ping();
    for (let attempt = 0; attempt < 2; attempt += 1) {
      await assert.rejects(
        () => client.execute('db', {}),
        /optional peer dependency.*npm install @shamir\/client@0\.1\.0-alpha\.1/,
      );
    }
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
