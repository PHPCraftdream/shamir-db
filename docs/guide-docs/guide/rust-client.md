בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Rust-клиент (`shamir-client`)

Как войти на сервер из Rust, проверить его личность и сменить пароль. Какие способы входа и транспорты есть — в [`client-matrix.md`](./client-matrix.md). Запросы собираются билдерами из `shamir_client::builder`.

## Вход по паролю

```rust
use shamir_client::{Client, ConnectOptions};
use zeroize::Zeroizing;

let options = ConnectOptions {
    addr: "127.0.0.1:7331".parse()?,
    server_name: "localhost".into(),
    username: "alice".into(),
    password: Zeroizing::new(password),
    accept_new_host: false,
    trusted_pin: Some(pin), // SHA256(server_pub_key)
    connect_timeout: None,
    handshake_timeout: None,
    request_timeout: None,
};
let client = Client::connect(options).await?;
client.ping().await?;
```

`connect_ws`, `connect_plain` (только loopback), `connect_ws_browser` и `connect_local` — те же правила на других транспортах; `connect_key*` — вход по ключу Ed25519, пин для него обязателен.

## Незнакомый сервер

Без `trusted_pin` и без `accept_new_host` вход по паролю возвращает `ClientError::UnknownServer { presented_pin }` — после проверки подписи challenge и до отправки чего-либо, производного от пароля. Сверьте отпечаток по доверенному каналу и повторите вход с ним.

```rust
let client = match Client::connect(options.clone()).await {
    Err(ClientError::UnknownServer { presented_pin }) => {
        confirm_with_user(presented_pin)?; // ваша проверка
        Client::connect(ConnectOptions {
            trusted_pin: Some(presented_pin),
            ..options
        })
        .await?
    }
    other => other?,
};
let pin = client.server_pub_key_pin(); // тот же отпечаток: сохраните его
```

## Смена пароля

```rust
use shamir_client::{ActiveKeysChoice, ClientError, CloseCause};

client
    .change_password(
        Zeroizing::new(old_password),
        Zeroizing::new(new_password),
        ActiveKeysChoice::KeepActive, // или RevokeAll; значения по умолчанию нет
    )
    .await?;
// Сервер завершил все сессии учётной записи, эту тоже.
assert!(matches!(
    client.ping().await,
    Err(ClientError::ConnectionClosed(CloseCause::PasswordChanged))
));
// Дальше — новый Client::connect с новым паролем.
```

- `KeepActive` оставляет ключи входа действующими, `RevokeAll` отзывает все.
- Новый пароль: от 12 до 1024 символов, не одни пробелы и не один повторённый символ; иначе `ClientError::InvalidPassword` и ничего не отправлено.
- Неверный старый пароль — `ClientError::Db` с кодом `access_denied`.
- Оба пароля и производные ключи затираются на всех путях.
- Таймаут или отмена после проверочного запроса оставляют исход неизвестным: войдите и выясните, какой пароль действует.

## Переподключение

`reconnect`, `reconnect_ws`, `reconnect_plain`, `reconnect_local` и `reconnect_ws_browser` продолжают сессию на новом соединении без пароля. Новый клиент помнит имя учётной записи: `change_password` и регистрация ключа (`begin_auth_key_enrollment` → `auth_key_enrollment_transcript(None, …)` → `add_auth_key`) работают на нём без `for_user`; привязка канала берётся от нового соединения.
