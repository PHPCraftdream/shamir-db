# ShamirDB Protocol Specification

Спецификация transport-agnostic аутентификации и сессий. Один auth протокол, много транспортов.

## Принципы

1. **Простота** — каждый документ читается изолированно, ≤ 600 строк
2. **Универсальность** — auth не зависит от транспорта
3. **Security first** — все ревью-фиксы внутри (см. SECURITY_MODEL.md)
4. **Browser-friendly** — JS/WASM клиенты first-class

## Архитектура

```
                  ┌─────────────────────────────────┐
                  │  AUTH_PROTOCOL.md               │
                  │  Transport-agnostic SCRAM       │
                  │  + Ed25519 + channel binding    │
                  └──────────────┬──────────────────┘
                                 │
              ┌──────────────────┼──────────────────┬──────────────────┐
              │                  │                  │                  │
        ┌─────▼─────┐      ┌─────▼─────┐     ┌──────▼──────┐    ┌──────▼──────┐
        │   TCP     │      │  WS (wss) │     │  Admin UI   │    │ Unix/Pipe   │
        │ (TLS|plain│      │ native +  │     │ static +    │    │ local IPC   │
        │ loopback) │      │ browser   │     │ Bearer REST │    │             │
        └───────────┘      └───────────┘     └─────────────┘    └─────────────┘
```

## Документы

### Core (нормативные)
- **[AUTH_PROTOCOL.md](AUTH_PROTOCOL.md)** — handshake, key derivation, errors. Transport-agnostic.
- **[SESSION_RESUMPTION.md](SESSION_RESUMPTION.md)** — fast reconnect, anti-downgrade rules.
- **[SUBSCRIPTIONS.md](SUBSCRIPTIONS.md)** — live subscriptions v1.1: SubscribeOp/UnsubscribeOp, PushEnvelope, grant rejection codes, filter contract, early-buffer rule.
- **[CURSORS.md](CURSORS.md)** — server-side result cursors v1: CreateCursor/FetchNext/CancelCursor, CursorPage/CursorClosed, error codes. Backed by real MVCC-snapshot-pinned engine/session state (not wire-only scaffolding).
- **[TOKEN_API.md](TOKEN_API.md)** — REST и WebSocket по bearer API-токену (HTTP, WS, HTTPS, WSS): формат токена, проверка, allowlist запросов, статусы, коды закрытия 4010-4014 и 1013, браузерный WebSocket endpoint, выдача токенов. Отдельный путь без SCRAM; SCRAM-протокол не меняет. Статус: спецификация, реализация не начата.
- **[WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md)** — DB body codec: named (string-keyed) and numeric (declaration-index) forms of the `DbRequest`/`DbResponse` bodies, root sniffing, per-transport reply codec and failure behaviour, `x-shamir-body-codec` header, rollout state. Numeric value semantics (integer widths) are in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).
- **[TOKEN_LOGIN_HTTP.md](TOKEN_LOGIN_HTTP.md)** — proposed fresh-password HTTP proof ceremony issuing ordinary scoped bearer token; no cookie/session/shared SCRAM enum change; unimplemented.

### Reference (informative)
- **[TRANSACTION_OUTCOMES.md](TRANSACTION_OUTCOMES.md)** — transaction status/reason/error, WAL durability warnings, materialization, `invalid_request` and other batch error codes, interactive handle cleanup and retry decisions.
- **[SECURITY_MODEL.md](SECURITY_MODEL.md)** — adversary model, threat coverage, non-guarantees.
- **[IMPLEMENTATION_GUIDE.md](IMPLEMENTATION_GUIDE.md)** — operational details (storage, observability, audit, recovery runbooks).

### Transport bindings
- **[TRANSPORT_TCP.md](TRANSPORT_TCP.md)** — TCP (TLS или plain loopback).
- **[TRANSPORT_WS.md](TRANSPORT_WS.md)** — WebSocket (wss; native + browser endpoints).
- **[TRANSPORT_UNIX.md](TRANSPORT_UNIX.md)** — local IPC (Unix domain socket / Windows Named Pipe).
- **[ADMIN_UI_HOSTING.md](ADMIN_UI_HOSTING.md)** — static admin UI (REST-набросок заменён TOKEN_API.md).
- **[TOKEN_API.md](TOKEN_API.md)** — токен-listener `kind: http` (REST + WebSocket по Bearer).

### Clients
- **[CLIENT_BROWSER.md](CLIENT_BROWSER.md)** — browser SDK: WASM crypto, CSP, anti-XSS.

### Future (вне `docs/guide-docs/client-server-protocol-spec/`)
- **[../../dev-artifacts/roadmap/ROADMAP.md](../../dev-artifacts/roadmap/ROADMAP.md)** — v1.1+ planned features.

### Diagrams
- **[diagrams/](diagrams/)** — Mermaid sequence + state diagrams для всех flows. Renders на GitHub inline.

### Test vectors
- `crates/net/shamir-connect/test-vectors/` — per-vector JSON+TOML pairs, **fulfilled**
  for v1 (release blocker). See AUTH_PROTOCOL §16 for the real location/format
  and the full file list. (The historically-referenced `test-vectors/auth_v1.msgpack`
  never existed; the JSON+TOML convention is the real, working one.)

## Версионирование

- `auth_init.version: u8` — major version **AUTH_PROTOCOL.md**. Единственная версия в handshake.
- Каждый документ имеет свою версию в header. Backward-compat = minor bump. Wire-breaking = major bump.
- Domain tags привязаны к version своего документа: `SHAMIR-TICKET-v2` может появиться без `SHAMIR-AUTH-v2`.
- Compatibility matrix — IMPLEMENTATION_GUIDE.md §9.

## Статус

**v1 — draft, не заморожен.** Wire-формат может меняться несовместимо до первого стабильного релиза. Test vectors — `crates/net/shamir-connect/test-vectors/`.
