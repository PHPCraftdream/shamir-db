/**
 * Connection matrix — every napi connection variant against ONE server that
 * exposes TCP+TLS, WS+TLS, the browser-profile WS+TLS listener, plain loopback
 * TCP and a local IPC listener — five listeners in all
 * (see helpers/matrix-server.js).
 *
 * The matrix server is started lazily by the first test and stopped by the
 * last one; the shared `server`/`client` of the orchestrator are not used.
 */

'use strict';

const process = require('process');
const { Query, filter, write } = require('@shamir/client');
const shamirClient = require('shamir-client');
const { ShamirClient } = shamirClient;
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assert, assertEq, assertThrows, fixtures }) {
  // Bounded deadlines so a hung connect fails the test instead of the run.
  const SESSION_TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };
  const RESUME_TIMEOUTS = { handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };
  const LOCAL_TIMEOUTS = { connectTimeoutMs: 10000, requestTimeoutMs: 30000 };
  const RESUME_LOCAL_TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };

  let matrixPromise = null;
  let counter = 0;
  // The server admits at most 16 live sessions per user (MAX_SESSIONS_PER_USER), so
  // the suite shares ONE admin session and uses a fresh ordinary user for every
  // session-and-resume case.
  let sharedAdminPromise = null;

  function matrix() {
    if (matrixPromise === null) matrixPromise = startMatrixServer();
    return matrixPromise;
  }

  function unique(prefix) {
    counter += 1;
    return `${prefix}-${process.pid}-${counter}`;
  }

  async function closeQuietly(c) {
    if (c) {
      try {
        await c.close();
      } catch (_) {
        /* best-effort cleanup */
      }
    }
  }

  async function adminTcp(m) {
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
  }

  function sharedAdmin(m) {
    if (sharedAdminPromise === null) sharedAdminPromise = adminTcp(m);
    return sharedAdminPromise;
  }

  // A fresh table with one seeded row, built with the shared fixtures.
  async function freshDb(admin, label) {
    const db = await fixtures.setupDb(admin, label, ['t']);
    await fixtures.seed(admin, db, 't', [{ id: 'a', qty: 1 }]);
    return db;
  }

  async function readRows(c, db, id) {
    const resp = await c.execute(db, {
      id: 'r',
      queries: { r: Query.from('t').where(filter.eq('id', id)).build() },
    });
    return resp.results.r.records;
  }

  async function writeRow(c, db, id, qty) {
    await c.execute(db, {
      id: 'w',
      queries: { w: write.upsert('t', { id }, { id, qty }) },
    });
  }

  function browserSessionOpts(m, user) {
    return {
      host: m.host,
      port: m.ports.browser,
      serverName: 'localhost',
      origin: m.browserOrigin,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      caPem: m.caPem,
      ...SESSION_TIMEOUTS,
    };
  }

  function browserResumeOpts(m, first) {
    return {
      host: m.host,
      port: m.ports.browser,
      serverName: 'localhost',
      origin: m.browserOrigin,
      ticket: first.resumptionTicket(),
      trustedPin: first.serverPubKeyPin(),
      caPem: m.caPem,
      ...RESUME_TIMEOUTS,
    };
  }

  // Secret material must never appear in an error message, in any common
  // text encoding.
  // A refusal must come from the server or the transport, not from wrapper validation
// (TypeError) and not from a timeout.
function isServerRefusal(e) {
  return !(e instanceof TypeError) && !/timed? ?out|timeout/i.test(String(e && e.message));
}

function leaks(message, bufs) {
    for (const b of bufs) {
      const buf = Buffer.from(b);
      if (buf.length === 0) continue;
      if (message.toLowerCase().includes(buf.toString('hex'))) return true;
      if (message.includes(buf.toString('base64'))) return true;
      if (message.includes(buf.toString('base64url'))) return true;
    }
    return false;
  }

  async function ordinaryUser(admin) {
    const name = unique('matrix-user');
    const password = `pw-${unique('secret')}-Zx9`;
    await admin.createScramUser(name, password, []);
    return { name, password };
  }

  // A fresh ordinary user with its own SCRAM session over TCP+TLS.
  async function freshUserTcp(m) {
    const user = await ordinaryUser(await sharedAdmin(m));
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
  }

  test('matrix server starts with five listeners', async () => {
    const m = await matrix();
    assert(m.caPem.includes('BEGIN CERTIFICATE'), 'caPem must be a PEM certificate');
    assert(m.ipcAddr.length > 0, 'ipc address must be set');
    assertEq(m.browserOrigin, 'https://shamir.test');
    assertEq(Object.keys(m.ports).sort().join(','), 'browser,plain,tcp,ws');
  });

  // ─── connectWs ─────────────────────────────────────────────────────────

  test('connectWs: scram session, ping and execute round trip', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectWs({
      host: m.host,
      port: m.ports.ws,
      serverName: 'localhost',
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
      const db = await freshDb(c, 'mx_ws');
      const rows = await readRows(c, db, 'a');
      assertEq(rows.length, 1);
    } finally {
      await closeQuietly(c);
    }
  });

  // ─── connectPlain ──────────────────────────────────────────────────────

  test('connectPlain: loopback plain TCP ping', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
    } finally {
      await closeQuietly(c);
    }
  });

  test('connectPlain: non-loopback host is refused before any socket', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectPlain({
          host: '192.0.2.1',
          port: m.ports.plain,
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /loopback/i.test(e.message),
      'non-loopback plain connect must name the loopback rule'
    );
  });

  // ─── connectLocal ──────────────────────────────────────────────────────

  test('connectLocal: IPC listener ping', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectLocal({
      addr: m.ipcAddr,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...LOCAL_TIMEOUTS,
    });
    try {
      await c.ping();
    } finally {
      await closeQuietly(c);
    }
  });

  // ─── resume / resumeWs ─────────────────────────────────────────────────

  test('resume: TCP+TLS resumption from a fresh session ticket', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resume({
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  test('resumeWs: ticket obtained over TCP', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resumeWs({
        host: m.host,
        port: m.ports.ws,
        serverName: 'localhost',
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  test('resumeWs: ticket obtained over WS', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectWs({
      host: m.host,
      port: m.ports.ws,
      serverName: 'localhost',
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resumeWs({
        host: m.host,
        port: m.ports.ws,
        serverName: 'localhost',
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  // ─── browser-profile WebSocket ───────────────────────────────────────

  test('connectWsBrowser: session over the browser profile runs a batch', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectWsBrowser(browserSessionOpts(m, { name: m.user, password: m.password }));
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
      const db = await freshDb(c, 'mx_browser');
      await writeRow(c, db, 'b', 7);
      assertEq((await readRows(c, db, 'b')).length, 1);
    } finally {
      await closeQuietly(c);
    }
  });

  test('connectWsBrowser: missing Origin is refused before the native call', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => e instanceof TypeError && /origin/.test(e.message),
      'missing Origin must be refused by the JS wrapper'
    );
  });

  test('connectWsBrowser: empty Origin is refused by the listener (400)', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          origin: '',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /400/.test(e.message),
      'empty Origin must be refused by the listener'
    );
  });

  test('connectWsBrowser: wrong Origin is refused by the listener (403)', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          origin: 'https://evil.example',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /403/.test(e.message),
      'wrong Origin must be refused by the listener'
    );
  });

  test('resumeWsBrowser: ticket obtained over the browser profile resumes there', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectWsBrowser(browserSessionOpts(m, user));
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resumeWsBrowser(browserResumeOpts(m, first));
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  // ─── resume over plain TCP and local IPC ────────────────────────────

  test('resumePlain: ticket obtained over plain TCP resumes over plain TCP', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resumePlain({
        host: m.host,
        port: m.ports.plain,
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  test('resume: plain ticket upgrades to TCP+TLS', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resume({
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  test('resumePlain: native TLS ticket is refused (anti-downgrade)', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    try {
      const ticket = Buffer.from(first.resumptionTicket());
      const pin = Buffer.from(first.serverPubKeyPin());
      // The exact server code is intentionally not asserted; the refusal
      // itself is the assertion.
      const err = await assertThrows(() =>
        ShamirClient.resumePlain({
          host: m.host,
          port: m.ports.plain,
          ticket,
          trustedPin: pin,
          ...RESUME_TIMEOUTS,
        }),
        isServerRefusal,
        'native TLS ticket over plain TCP must be refused by the server',
      );
      assert(!leaks(err.message, [ticket, pin]), 'error must not echo ticket or pin');
    } finally {
      await closeQuietly(first);
    }
  });

  test('resumeWsBrowser: native TLS ticket is refused (anti-downgrade)', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    try {
      const ticket = Buffer.from(first.resumptionTicket());
      const pin = Buffer.from(first.serverPubKeyPin());
      // The exact server code is intentionally not asserted; the refusal
      // itself is the assertion.
      const err = await assertThrows(
        () => ShamirClient.resumeWsBrowser(browserResumeOpts(m, first)),
        isServerRefusal,
        'native TLS ticket over the browser profile must be refused by the server',
      );
      assert(!leaks(err.message, [ticket, pin]), 'error must not echo ticket or pin');
    } finally {
      await closeQuietly(first);
    }
  });

  test('resumeLocal: ticket obtained over IPC resumes over IPC', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectLocal({
      addr: m.ipcAddr,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...LOCAL_TIMEOUTS,
    });
    let resumed = null;
    try {
      const ticket = first.resumptionTicket();
      assert(ticket !== null && ticket.length > 0, 'expected a resumption ticket');
      resumed = await ShamirClient.resumeLocal({
        addr: m.ipcAddr,
        ticket,
        trustedPin: first.serverPubKeyPin(),
        ...RESUME_LOCAL_TIMEOUTS,
      });
      await resumed.ping();
    } finally {
      await closeQuietly(resumed);
      await closeQuietly(first);
    }
  });

  test('forged ticket is refused over the browser profile, plain TCP and IPC', async () => {
    const m = await matrix();

    async function forgedCase(openSession, resumeCall) {
      const first = await openSession();
      try {
        const ticket = Buffer.from(first.resumptionTicket());
        const pin = Buffer.from(first.serverPubKeyPin());
        const forged = Buffer.from(ticket);
        forged[forged.length - 1] ^= 0xff;
        forged[0] ^= 0xff;
        const err = await assertThrows(() => resumeCall(first, forged, pin), isServerRefusal, 'forged ticket must be refused');
        assert(!leaks(err.message, [ticket, forged, pin]), 'error must not echo ticket or pin');
      } finally {
        await closeQuietly(first);
      }
    }

    // Browser profile.
    await forgedCase(
      () => ShamirClient.connectWsBrowser(browserSessionOpts(m, { name: m.user, password: m.password })),
      (first, forged, pin) =>
        ShamirClient.resumeWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          origin: m.browserOrigin,
          ticket: forged,
          trustedPin: pin,
          caPem: m.caPem,
          ...RESUME_TIMEOUTS,
        })
    );

    // Plain loopback TCP.
    await forgedCase(
      async () => {
        const user = await ordinaryUser(await sharedAdmin(m));
        return ShamirClient.connectPlain({
          host: m.host,
          port: m.ports.plain,
          username: user.name,
          password: user.password,
          acceptNewHost: true,
          ...SESSION_TIMEOUTS,
        });
      },
      (first, forged, pin) =>
        ShamirClient.resumePlain({
          host: m.host,
          port: m.ports.plain,
          ticket: forged,
          trustedPin: pin,
          ...RESUME_TIMEOUTS,
        })
    );

    // Local IPC.
    await forgedCase(
      async () => {
        const user = await ordinaryUser(await sharedAdmin(m));
        return ShamirClient.connectLocal({
          addr: m.ipcAddr,
          username: user.name,
          password: user.password,
          acceptNewHost: true,
          ...LOCAL_TIMEOUTS,
        });
      },
      (first, forged, pin) =>
        ShamirClient.resumeLocal({
          addr: m.ipcAddr,
          ticket: forged,
          trustedPin: pin,
          ...RESUME_LOCAL_TIMEOUTS,
        })
    );
  });

  test('resume: wrong pin rejects without echoing ticket or pin', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    try {
      const ticket = Buffer.from(first.resumptionTicket());
      const realPin = Buffer.from(first.serverPubKeyPin());
      const wrongPin = Buffer.from(realPin.map((b) => b ^ 0xff));
      const err = await assertThrows(() =>
        ShamirClient.resume({
          host: m.host,
          port: m.ports.tcp,
          serverName: 'localhost',
          ticket,
          trustedPin: wrongPin,
          ...RESUME_TIMEOUTS,
        })
      );
      assert(!leaks(err.message, [ticket, realPin, wrongPin]), 'error must not echo ticket or pin');
    } finally {
      await closeQuietly(first);
    }
  });

  test('resume: corrupted ticket rejects without echoing ticket or pin', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    try {
      const original = Buffer.from(first.resumptionTicket());
      const pin = Buffer.from(first.serverPubKeyPin());
      const corrupted = Buffer.from(original);
      corrupted[corrupted.length - 1] ^= 0xff;
      corrupted[0] ^= 0xff;
      const err = await assertThrows(() =>
        ShamirClient.resume({
          host: m.host,
          port: m.ports.tcp,
          serverName: 'localhost',
          ticket: corrupted,
          trustedPin: pin,
          ...RESUME_TIMEOUTS,
        })
      );
      assert(!leaks(err.message, [original, corrupted, pin]), 'error must not echo ticket or pin');
    } finally {
      await closeQuietly(first);
    }
  });

  // ─── retired token surface ─────────────────────────────────────────────

  test('retired token APIs are not exported', () => {
    assertEq(shamirClient.ShamirTokenHttpClient, undefined);
    assertEq(shamirClient.login, undefined);
    assertEq(ShamirClient.connectTokenWs, undefined);
    assertEq(ShamirClient.prototype.createApiToken, undefined);
  });

  test('matrix server teardown', async () => {
    if (sharedAdminPromise !== null) {
      try {
        await closeQuietly(await sharedAdminPromise);
      } catch (_) {
        /* admin connect failed; nothing to close */
      }
    }
    if (matrixPromise === null) return;
    let m = null;
    try {
      m = await matrixPromise;
    } catch (_) {
      return; // start failed; startMatrixServer already cleaned up
    }
    await m.stop();
  });
};
