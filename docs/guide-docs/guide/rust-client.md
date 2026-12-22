בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Rust-клиент (`shamir-client`): запись и чтение по именам

По проводу ходят не имена полей, а их номера (field id) из словаря репозитория. Приложению знать это не нужно: путь по именам описан ниже. Какие способы входа и транспорты есть — в [`client-matrix.md`](./client-matrix.md).

Зависимости примеров: `shamir-client`, `tokio`; `serde` — для разбора строк в структуры, `futures` — для курсоров, `shamir-types` — для макроса `mpack!`.

## Подключение и схема

```rust
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::{Client, ConnectOptions};
use zeroize::Zeroizing;

let client = Client::connect(ConnectOptions {
    addr: "127.0.0.1:3742".parse()?,
    server_name: "localhost".into(),
    username: "admin".into(),
    password: Zeroizing::new(b"secret".to_vec()),
    accept_new_host: true, // TOFU; дальше передавайте trusted_pin
    trusted_pin: None,
    connect_timeout: None,
    handshake_timeout: None,
    request_timeout: None,
})
.await?;

let mut db = Batch::new();
db.create_db("db", ddl::create_db("shop"));
client.execute("default", db.try_build()?).await?;

let mut schema = Batch::new();
schema.create_repo("repo", ddl::create_repo("main"));
schema.create_table("users", ddl::create_table("users").repo("main"));
client.execute("shop", schema.try_build()?).await?;
```

## Запись: один вызов `execute_named`

Замыкание наполняет батч. Везде, где билдер просит словарь, передайте `names.repo("<репозиторий>")` (таблицы без явного репозитория лежат в `main`). Клиент сам загрузит словарь, зарегистрирует новые имена, переведёт их в номера и отправит батч.

```rust
use shamir_client::builder::write::{doc, insert};
use shamir_types::mpack;

let reply = client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let ann = doc()
            .set("name", "Ann")?
            .set("age", 41)?
            // Вложенные объекты и списки: ключи на любой глубине — имена полей.
            .set_literal("address", mpack!({ "city": "Riga", "tags": ["a", "b"] }));
        batch.transactional();
        Ok(batch.try_insert("add", insert("users").row(ann), &main)?)
    })
    .await?;
```

То же для всего, что несёт имена: ключи `set`/`update`, цели `on_conflict`, пути индексов и схем, фильтры, сортировка, группировка.

```rust
use shamir_client::builder::write::{doc, update, upsert};
use shamir_client::builder::filter;

client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let change = update("users")
            .scoped(main.clone())
            .where_(filter::eq(&main, "name", "Ann")?)
            .set(doc().set("age", 42)?);
        batch.try_update("change", change)?;
        let put = upsert("users")
            .scoped(main)
            .key(doc().set("name", "Bob")?)
            .value(doc().set("age", 30)?);
        Ok(batch.try_upsert("put", put)?)
    })
    .await?;
```

Замыкание вызывается дважды (сбор имён и сборка), а после `dictionary_mismatch` — ещё два раза. Оно должно каждый раз собирать один и тот же батч и не иметь побочных эффектов.

## Чтение: строки с именами

`reply.response` — обычный `BatchResponse`: полные строки лежат под именами полей (плюс `_id`), проекции — под объявленными псевдонимами или именами полей, на любой глубине, включая вложенные батчи и `for_each`.

```rust
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::{select, Query};

#[derive(serde::Deserialize)]
struct Adult {
    who: String,
    city: String,
}

let reply = client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let city = select::field(main.as_ref(), ["address", "city"])?;
        let adults = Query::from("users")
            .with_scope(main.clone())
            .where_gt("age", 18)
            .select([select::named("who", "name"), select::unnamed(city)]);
        let total = select::sum(main.as_ref(), "age", 0)?;
        let totals = Query::from("users")
            .with_scope(main)
            .select([select::named("years", total), select::unnamed(select::count_all(0))]);
        Ok((batch.try_query("adults", adults)?, batch.try_query("totals", totals)?))
    })
    .await?;

let (adults, totals) = &reply.handles;
let adults: Vec<Adult> = reply.response.rows_as(adults)?; // who, city
let totals = reply.response.rows(totals); // years, count
```

Подписи колонок:

1. `select::named("псевдоним", item)` — объявленный псевдоним (в `q!` — `as`). В одном списке `select([..])` элементы одного типа: рядом с `named` остальные оборачиваются в `select::unnamed`.
2. Без псевдонима: имя поля (для пути — последний сегмент), `count`, `sum_<путь>`, имя функции, `expr`.
3. Две колонки с одной подписью — ошибка до отправки.

Результат `call` приходит одной строкой своего алиаса. Поле, которое никто никогда не записывал, ни с чем не совпадает; права на запись для такого чтения не нужны.

## Курсор и чтение по ключу

```rust
use futures::StreamExt;

let mut cursor = client
    .open_cursor_named("shop", 100, |names| {
        Ok(Query::from("users")
            .with_scope(names.repo("main"))
            .order_by_asc("age"))
    })
    .await?;
while let Some(row) = cursor.next().await {
    println!("{:?}", row?.get_value_str("name"));
}

// `key` — RecordId из поля `_id` прочитанной строки.
let record = client.get_record_named("shop", "main", "users", key).await?;
```

## Подписки

```rust
use shamir_client::builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_client::NamedPushData;

let reply = client
    .execute_named("shop", |batch, names| {
        let adults = filter::gt(&names.repo("main"), "age", 18)?;
        let source = SourceBuilder::table("users").filter(adults).build();
        Ok(batch.subscribe("sub", Subscribe::source(source).build()))
    })
    .await?;

let mut subscription = client.named_subscription(&reply, &reply.handles)?;
while let Some(push) = subscription.next().await {
    if let Some(NamedPushData::Change(change)) = push?.data {
        println!("{} {:?}", change.table, change.value);
    }
}
```

`client.name_record(db, repo, bytes)` называет поля в сырых записях (`value` событий `changes_since`, репликация).

## Низкоуровневый путь

Для биндингов и инструментов остаются номера:

1. `execute`, `execute_with_grants` — отправить батч и получить ответ с номерами.
2. `execute_with_touch` — отправить уже переведённый батч и назвать строки ответа. Имён он не регистрирует.
3. `dump_repo`, `refresh_repo`, `touch_fields`, `repo_scope` — словарь вручную.
4. `prepare_named` и `name_response` — две половины `execute_named`, если батч нужно отправить другим способом.

## Словарь и повторы

1. Неизвестный номер в ответе — одно обновление словаря, затем ошибка `ClientError::Protocol`; номер вместо имени не возвращается.
2. `dictionary_mismatch` означает, что ничего не выполнено: клиент выбрасывает словарь, загружает заново и повторяет один раз. Так же обрабатывается смена словаря, замеченная при регистрации имён, и отказ курсору или чтению по ключу из-за старого словаря.
3. Удаление, переименование и создание репозитория или БД, отправленные этим клиентом, сразу сбрасывают его кэш.
4. **Ограничение.** Если репозиторий удалил и создал заново *другой* клиент, сервер сейчас не сверяет incarnation словаря у обычного `execute`. Клиент заметит смену, когда встретит новое имя или неизвестный номер; до этого батч из одних знакомых имён уйдёт со старыми номерами. После пересоздания репозитория чужими руками переподключитесь.
5. Ошибка, пришедшая уже после ответа сервера (на этапе именования), означает, что батч выполнен: не повторяйте запись вслепую.
