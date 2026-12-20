בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Node.js-клиент (`shamir-client`, napi)

Как подключиться к серверу из Node.js нативным биндингом `shamir-client` (крейт `crates/client/shamir-client-node`). Какие способы входа и транспорты вообще есть — в [`client-matrix.md`](./client-matrix.md).

Батчи собираются билдерами из `@shamir/client` (`Batch`, `ddl`, `write`, `Query`, `filter`): `Batch.create(id).add(alias, операция)....build()`. Объект `{ id, queries }` руками не пишется.

Схемные миграции приложения из Node идут через типизированный API `@shamir/client` (`ApplicationMigrationClient`, `ApplicationMigrationSet`) поверх этого же биндинга как транспорта — см. [`SCHEMA_MIGRATIONS.md`](../../../crates/client/shamir-client-ts/docs/SCHEMA_MIGRATIONS.md).

```js
const { Batch, ddl, write, Query, filter } = require('@shamir/client');
```

## Сессия (SCRAM): TCP+TLS

```js
const { ShamirClient } = require('shamir-client');

const client = await ShamirClient.connect({
  host: '127.0.0.1',
  port: 7331,
  serverName: 'localhost',
  username: 'alice',
  password: 'secret',
  acceptNewHost: true, // TOFU: запомнить пин сервера при первом подключении
});

await client.execute('default', Batch.create('mk')
  .add('mk', ddl.createDb('shop'))
  .build());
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
console.log(resp.results.r.records);

await client.close();
```

`client.authKind()` возвращает `'scram'`.

## WebSocket, plain loopback, IPC

Параметры похожи на `connect` (`host`, `port`, `username`, `password`, `acceptNewHost`, таймауты), но не одинаковы: у `connectPlain` нет `serverName` (TLS нет), а `connectLocal` вместо `host`/`port` принимает `addr` и не имеет `handshakeTimeoutMs`. Точные имена опций — в `js/wrapper.d.ts`.

Таймауты (`connectTimeoutMs`, `handshakeTimeoutMs`, `requestTimeoutMs`): если опцию не указать, остаётся значение по умолчанию из ядра; `0` означает «истечь немедленно», а не «без ограничения».

```js
// Сессия по WebSocket (слушатель ws, profile: tls_exporter).
const ws = await ShamirClient.connectWs({
  host: '127.0.0.1', port: 7333, serverName: 'localhost',
  username: 'alice', password: 'secret', acceptNewHost: true,
});

// Браузерный профиль WebSocket: слушатель ws, profile: tls_no_export,
// путь /shamir/v1/browser; Origin обязателен и должен быть в allowlist слушателя.
const browser = await ShamirClient.connectWsBrowser({
  host: '127.0.0.1', port: 7334, serverName: 'localhost',
  origin: 'https://app.example',           // пустая строка = заголовка нет, слушатель откажет
  username: 'alice', password: 'secret', acceptNewHost: true,
  caPem: fs.readFileSync('ca.pem', 'utf8'), // доверять этому сертификату; без него — WebPKI-корни
});

// TCP без TLS: только loopback.
const plain = await ShamirClient.connectPlain({
  host: '127.0.0.1', port: 7332,
  username: 'alice', password: 'secret', acceptNewHost: true,
});

// Локальный IPC: путь к Unix socket или имя Named Pipe.
const local = await ShamirClient.connectLocal({
  addr: process.platform === 'win32' ? '\\\\.\\pipe\\shamir' : '/run/shamir.sock',
  username: 'alice', password: 'secret', acceptNewHost: true,
});
```

- `connectPlain` **только для loopback**: для любого другого адреса он отвечает ошибкой, в тексте которой есть `loopback`, и не открывает сокет.
- `connectWs` и `connectPlain` подключаются к **первому** адресу, в который разрешилось имя хоста; перебора адресов нет.
- `connectWsBrowser` — браузерный профиль WebSocket: без Origin (или с Origin вне allowlist слушателя) upgrade отклоняется (400/403); `serverName` — имя, с которым сверяется сертификат; `caPem` — PEM доверенного CA, по умолчанию встроенные WebPKI-корни.

## Resume по билету

После обычного входа клиент хранит билет возобновления. Он позволяет открыть новую сессию без пароля. Билет одноразовый — после использования сервер выдаёт следующий, поэтому для каждого resume берите билет свежей сессии.

```js
const first = await ShamirClient.connect({ /* ... как выше ... */ });
const ticket = first.resumptionTicket();      // Buffer | null
const trustedPin = first.serverPubKeyPin();   // Buffer, 32 байта

// TCP+TLS
const a = await ShamirClient.resume({
  host: '127.0.0.1', port: 7331, serverName: 'localhost', ticket, trustedPin,
});

// WebSocket (билет, полученный по TCP или по WS, подходит к обоим)
const b = await ShamirClient.resumeWs({
  host: '127.0.0.1', port: 7333, serverName: 'localhost', ticket, trustedPin,
});

// Для resumePlain/resumeLocal/resumeWsBrowser билет берётся из сессии соответствующего транспорта
// (анти-даунгрейд см. ниже), поэтому в примере ниже ticket и trustedPin — из сессии того же транспорта.

// Браузерный профиль (билет должен быть получен там же: браузерный -> браузерный)
const c = await ShamirClient.resumeWsBrowser({
  host: '127.0.0.1', port: 7334, serverName: 'localhost',
  origin: 'https://app.example', ticket, trustedPin, caPem,
});

// TCP без TLS (только loopback) и локальный IPC
const d = await ShamirClient.resumePlain({
  host: '127.0.0.1', port: 7332, ticket, trustedPin,
});
const e = await ShamirClient.resumeLocal({
  addr: process.platform === 'win32' ? '\\\\.\\pipe\\shamir' : '/run/shamir.sock',
  ticket, trustedPin,
});
```

Анти-даунгрейд: сервер отклоняет resume, если привязка канала нового слушателя СЛАБЕЕ, чем при аутентификации. Силы: plain/IPC (0x00) < браузерный профиль (0x02) < TLS exporter (0x01). Разрешено: plain -> plain, plain -> сильнее (например, TCP+TLS), браузерный -> браузерный, IPC -> IPC. Запрещено: билет TLS-exporter возобновить по plain TCP или браузерному профилю.

Неверный пин или испорченный билет — ошибка; текст ошибки не содержит ни билета, ни пина.

## Ошибки и секреты

- Ошибки уровня базы приходят как `ShamirDbError` с полем `.code`; ошибки транспорта и входа — обычный `Error`.
- Тексты ошибок не содержат пароль, билет и пин.
- **Строку или `Buffer` в JavaScript нельзя гарантированно затереть**: пароль и билет остаются в памяти процесса, пока их не соберёт сборщик мусора, и могут попасть в дамп. Держите их как можно короче и не логируйте. Это ограничение среды JavaScript, а не биндинга.
