# Admin UI Hosting

HTTP-сервер для **раздачи статической admin SPA**. **Не** primary auth transport. Auth — через WS или TCP (см. TRANSPORT_WS.md, TRANSPORT_TCP.md).

(Этот документ заменяет removed `TRANSPORT_HTTP.md`.)

---

## 1. Endpoints

```
GET  /admin/                        — admin SPA index.html
GET  /admin/static/*                — bundle (JS/CSS/WASM)
GET  /shamir/v1/health              — liveness probe (no auth)
GET  /shamir/v1/version             — version, supported protocol versions (no auth)
GET  /admin/metrics                 — Prometheus metrics — НЕ РЕАЛИЗОВАН: метрики отдаёт observability-listener (`observability.addr`, `/metrics`)
```

WS upgrade endpoints `/shamir/v1` и `/shamir/v1/browser` обслуживаются SCRAM-listener-ами `kind: ws` (см. TRANSPORT_WS.md).

---

## 2. Auth Flow

**HTTP не делает primary auth.** Клиент получает session_id через WS-handshake (либо native либо browser endpoint) и дальше работает по WebSocket. REST-вызовов к данным у сервера нет.

---

## 3. REST

REST-маршрутов у сервера нет: работа с данными идёт по сессии (WebSocket/TCP/IPC).

---

## 4. Static Admin UI Delivery

### 4.1. Bundle structure

```
/admin/                          → index.html
/admin/static/main.<hash>.js     → app bundle
/admin/static/main.<hash>.css
/admin/static/argon2.<hash>.wasm → ~30 KB
```

URLs содержат content hash для cache busting + Subresource Integrity.

### 4.2. Server config

```toml
[admin_ui]
enabled = true                        # default false
addr = "0.0.0.0:7335"                 # отдельный listener
allowed_origins = ["https://admin.example.com"]   # для CORS preflight (не auth)
```

For same-origin browser login, keep the admin UI on its separate HTTPS listener and configure a reverse proxy to route the SCRAM WebSocket paths used by the UI to their SCRAM listener. The edge terminates TLS, rejects HTTP, sanitizes/replaces XFF, preserves validated Host/Origin, and adds HSTS. Protect/isolate or authenticate the loopback backend; local processes can otherwise forge XFF or observe credentials. No CORS is added. Exempt the trusted proxy only from per-IP accept caps; global limits still apply.

### 4.3. Admin UI not used → endpoint disabled

Если admin UI не нужен — `enabled = false`, `/admin/*` возвращает 404.

---

## 5. Security Headers (mandatory для admin UI)

`GET /admin/*`:

```
Strict-Transport-Security: max-age=31536000; includeSubDomains
Content-Security-Policy: default-src 'self';
                         connect-src 'self' wss://<same-host>;
                         script-src 'self';
                         style-src 'self';
                         img-src 'self' data:;
                         frame-ancestors 'none';
                         form-action 'none';
                         base-uri 'self'
X-Content-Type-Options: nosniff
X-Frame-Options: DENY
Referrer-Policy: no-referrer
Permissions-Policy: geolocation=(), microphone=(), camera=()
Cache-Control: no-store, no-cache, must-revalidate, max-age=0
```

`script-src 'self'` БЕЗ `'wasm-unsafe-eval'`. WASM загружается через `instantiateStreaming(fetch('argon2.wasm'))` который **не** требует `wasm-unsafe-eval` (это только для `WebAssembly.compile()` от inline source).

---

## 6. CORS

6.1. Admin UI fetches только same-origin → CORS не нужен.

6.2. REST-маршрутов `/shamir/v1/*` нет; CORS касается только раздачи admin SPA (см. §4.2).

---

## 7. TLS

7.1. **HTTPS only** для production. Plain HTTP — только loopback.

7.2. TLS config — идентичен TRANSPORT_TCP §3 (TLS 1.3, no 0-RTT).

7.3. Browser обычно требует валидный CA cert. Решения:
- Self-signed с manual trust (dev / internal)
- Public CA cert (Let's Encrypt) — **не** меняет identity model: pin всё равно Ed25519 server key

---

## 8. Rate Limits

- `/shamir/v1/health`, `/shamir/v1/version`: 100/sec per IP
- `/admin/*`: 100/sec per IP (static delivery, не security-критично)

---

## 9. Test Checklist

- GET /admin/ → CSP, HSTS headers presence
- GET /admin/static/argon2.wasm → Content-Type: application/wasm
- CSP violations при попытке inline script — browser blocks
- CORS preflight для allowed origin → headers present; для disallowed → no CORS headers
- WASM load via instantiateStreaming работает без `wasm-unsafe-eval`
- Subresource Integrity на bundle script tag
