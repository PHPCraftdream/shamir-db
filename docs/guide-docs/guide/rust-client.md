בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Rust-клиент (`shamir-client`)

Транзакции, подтверждение опасных операций, вход по ключу и разбор ошибок в крейте `crates/client/shamir-client`. Какие способы входа и транспорты есть — в [`client-matrix.md`](./client-matrix.md). Запросы собираются билдером `shamir_client::builder`; руками `BatchRequest` не пишется.

## Интерактивные транзакции

```rust
use shamir_client::{CommitResult, IsolationLevel};

// `debit`, `credit` — BatchRequest из билдера; транзакция на один репозиторий.
let tx = client
    .transaction("shop", "main", Some(IsolationLevel::Serializable))
    .await?;
tx.execute(debit).await?;
tx.execute(credit).await?;
let CommitResult::Committed { visibility, .. } = tx.commit(None).await?;
```

- `transaction` возвращает `Transaction`: `execute`, `commit`, `rollback`, `handle`, `snapshot_version`, `isolation`. `?` из `execute` уронит область, и транзакция откатится.
- То же по «сырому» номеру: `tx_begin`, `tx_execute`, `tx_commit`, `tx_rollback`. Номер действует только в своей сессии. Переподключённый клиент (`reconnect`) — та же сессия и может продолжить по номеру.
- В сессии не больше одной открытой транзакции.

### Откат при `drop`

`Transaction`, брошенная без `commit` и `rollback` (ранний `?`, паника, отменённый future), откатывается **по мере возможности**: `drop` не может ждать, поэтому клиент шлёт откат перед следующим своим запросом или в `close()`. До этого сервер держит транзакцию и её блокировки, не дольше своего предельного срока жизни. Так же и при потере соединения: разрыв сам по себе ничего не фиксирует и не откатывает. Нужно освободить сразу — вызовите `rollback()`.

### Параметры

| Что | Где задаётся |
|---|---|
| изоляция: `Snapshot` (по умолчанию), `Serializable`, `Pessimistic` | `transaction` / `tx_begin` |
| ожидание видимости (`VisibilityWait`) | `commit` / `tx_commit`; в пакете внутри транзакции сервер его отклоняет |
| лимиты и предельное время выполнения | `limits` пакета, переданного в `execute` |
| таймаут ответа на клиенте | `ConnectOptions::request_timeout` |
| `durability` | поля у интерактивной транзакции в протоколе нет: значение `durability` пакета внутри неё сервер не применяет; действует настройка репозитория |

Транзакция из одного пакета без интерактивности — `execute_transactional`.

### Исход `commit`

| Результат | Что случилось |
|---|---|
| `Ok(CommitResult::Committed { .. })` | зафиксировано; `visibility` и предупреждение о durability — внутри |
| `Err(ClientError::TransactionOutcome(info))`, `info.status == Aborted` | отменено; причина — `error.abort_reason()` |
| `Err(..)` и `error.is_outcome_unknown() == true` | неизвестно: не повторяйте запись, пока не сверите состояние |
| прочие `Err(..)` | отклонено, ничего не записано |

SDK ничего не повторяет сам и не откатывает транзакцию после неизвестного исхода.

## Подтверждение опасных операций

Сервер требует у разрушающих операций (удаления, миграции, права, пользователи, группы, история, замена функций и валидаторов) метку HMAC от ключа сессии. Ключ не покидает клиента: операцию подписывает `sign_op`.

```rust
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;

let mut batch = Batch::new();
batch.id(1);
batch.op("drop", client.sign_op("shop", ddl::drop_table("old_items").if_exists())?);
client.execute("shop", batch.try_build()?).await?;
```

- `sign_op(db, op)` принимает билдер разрушающей операции (вызывать `.hmac(..)` не нужно) или готовый `BatchOp`, в том числе вложенный пакет или цикл `for_each`: метки получают все операции внутри. Операция без метки возвращается без изменений.
- `db` — та база, на которой пакет выполнится. Метка действует только в этой сессии.
- `chmod`, `chown`, `chgrp`, `create_scram_user`, `set_superuser`, `set_replicator` подписывают сами.

```rust
client.set_superuser("operator", true).await?;
client.set_replicator("follower", true).await?;
```

Обе операции — только для суперпользователя; последнего суперпользователя снять нельзя; сессии изменённой учётной записи заканчиваются.

## Вход по ключу в браузерном профиле

Слушатель `ws`, `profile: tls_no_export` (за прокси, который обрывает TLS). Ключ заранее добавлен к учётной записи (`begin_auth_key_enrollment`, `add_auth_key`), пин сервера обязателен.

```rust
use shamir_client::{Client, CredentialKey, KeyConnectOptions, WssTrust};

let client = Client::connect_key_ws_browser(
    KeyConnectOptions {
        addr,
        server_name: "db.example.com".into(),
        username: "app".into(),
        kid,
        credential: CredentialKey::from_hex(&seed_hex)?,
        trusted_pin,
        canonical_authority: String::new(),
        origin: Some("https://app.example.com".into()), // из allowlist слушателя
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    },
    WssTrust::webpki_roots(),
)
.await?;
```

Переподключение такой сессии — `reconnect_ws_browser`. Остальные транспорты: `connect_key`, `connect_key_ws`, `connect_key_plain`, `connect_key_local`.

## Ошибки

| Метод `ClientError` | Смысл |
|---|---|
| `is_retryable()` | тот же запрос (после отменённого `commit` — вся транзакция) может пройти со второй попытки |
| `client_action()` | что делать приложению: `ClientAction`, имена как у TypeScript (`as_str()`) |
| `is_outcome_unknown()` | запись могла быть применена; сначала сверьте состояние |

Таблица кодов — та же, что у TypeScript-клиента (`core/support/errors.ts`). Одно отличие: истёкший `request_timeout` здесь **не** повторяем — запрос мог быть записью с неизвестным исходом (`ShamirTimeoutError` в TypeScript помечен повторяемым). Таймауты соединения и рукопожатия повторяемы.
