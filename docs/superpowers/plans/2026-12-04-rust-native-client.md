# Rust-порт нативного клиента TRANSAQ — план реализации

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** перенести на Rust клиентский стек `native/` (без XML-коннектора), получить crate `txmlconnector-native`, готовый к публикации на crates.io. Тесты crate работают офлайн и сверяются с Go по golden-файлам.

**Architecture:** crate в `rust/`, модули повторяют Go-пакеты один к одному: `model`, `crypto`, `wire`, `records`, `session`, `client`, `testserver`. Сетевой ввод-вывод на tokio. Соединением владеет задача-актор (`session::actor`), которая всегда доводит начатый обмен до конца. Эталон DLL доходит до Rust по цепочке: Go-тест `native/rustgolden_test.go` пишет события клиента в JSON, а Rust проигрывает те же сценарии и сравнивает результат.

**Tech Stack:** Rust 1.100.1 (edition 2024, toolchain закреплён), tokio, sha1, thiserror, encoding_rs, serde (опционально); для тестов flate2, hex, serde_json. В Go — только тестовый файл `native/rustgolden_test.go`.

**Spec:** [docs/superpowers/specs/2026-12-04-rust-native-client-design.md](../specs/2026-12-04-rust-native-client-design.md)

## Global Constraints

- Rust 1.100.1 (решение пользователя): `rust/rust-toolchain.toml` с `channel = "1.100.1"` и компонентами `rustfmt`, `clippy`; `rust-version = "1.100.1"`; edition 2024; CI использует `dtolnay/rust-toolchain@1.100.1`. Зависимости runtime: `tokio` (`net`, `time`, `sync`, `rt`, `macros`, `io-util`), `sha1`, `thiserror`, `encoding_rs`, `flate2` (zlib/deflate, бэкенд `miniz_oxide`, решение пользователя 2026-12-04), `quick-xml` (шаблоны маржи, решение пользователя 2026-12-04); опциональная `serde` (feature `serde`, derive). Dev: `tokio` (`rt-multi-thread`, `test-util`), `flate2`, `hex`, `serde_json`, `serde`. Прочие зависимости — только с согласия пользователя.
- Секреты не попадают в код, фикстуры, логи и `Debug`. Логин и пароль берутся только из `std::env::var("TC_LOGIN"/"TC_PASSWORD")`. В тестах используются обезличенные `TESTLOGIN`/`TESTCLIENT`/`TESTUNION` и тестовый пароль из Go-тестов (`testPassword` в `native/*_test.go`).
- Деньги и объёмы — `model::Decimal { units: i64, scale: u8 }`. `f64` только там, где в Go `float64` (на проводе `D`). Время — `model::Timestamp` (UTC).
- `RQ_TRANSACT` никогда не повторяется автоматически. Если исход неизвестен — `Error::OutcomeUnknown { transaction_id }`.
- Тесты не ходят в сеть и не требуют DLL/Wine. Живые тесты помечены `#[ignore]` и требуют `TC_LOGIN`/`TC_PASSWORD`.
- Фикстуры не копируются: их читают из `../native/**/testdata` относительно `env!("CARGO_MANIFEST_DIR")`.
- Комментарии в коде на английском, документация (`rust/README.md`, `docs/`) на русском. Doc-комментарии переносят ссылки на DLL (`FUN_…`, RE-задачи, статусы S/O/D/I) из Go-кода.
- Публичны только `Client`, `ClientConfig`, `RunOptions`, `Subscription`, `HistoryRequest`, `TickRequest`, `TimeDiff`, `Error`, `Result`, `DialFn`, `AsyncStream`, `Stats`, модуль `model`, `session::{Info, ClientInfo}` и feature `testserver`. Модули `crypto`, `wire`, `records`, остальной `session` — `pub(crate)`. Публичные struct/enum — `#[non_exhaustive]`, `#![warn(missing_docs)]`.
- Имена файлов повторяют Go: `native/x/foo.go` → `rust/src/x/foo.rs`, `native/client_foo.go` → `rust/src/client/foo.rs`. Rust-тесты, перенесённые из Go, называются как Go-тест в `snake_case` (`TestCRC16` → `crc16`, `TestDecodeRejectsCorruption` → `decode_rejects_corruption`).
- Типизированные байтовые константы Go (`type TxKind byte`, статусы, флаги) в Rust — newtype `pub struct X(pub u8)` с ассоциированными константами. В JSON они сериализуются числом, как в Go.
- Перед каждым commit: `make rust-verify` (после Task 1) и `make verify`, если менялся Go. Сообщения коммитов — Conventional Commits, без строк про AI/Claude и без `Co-Authored-By`.

## Review Focus

1. **Вызывающий бросает или упускает по таймауту future транзакции уже после записи кадра.** Ожидание: повтора нет, ожидающий получает `OutcomeUnknown { transaction_id }`, поздний ответ пропускается, следующий запрос по тому же соединению проходит. Тест в Task 12.
2. **Сервер рвёт соединение посреди `run`** (EOF или BYE). Ожидание: `ServerStatus { recover: true }`, затем либо `ServerStatus { connected: true }` после восстановления, либо `connected: false` с `err` по истечении TTL сессии. Подписки восстанавливаются по `Symbol`, сделки на стыке не дублируются. Тесты в Task 15.
3. **Запись с неизвестным тегом посреди `RQ_MAIN`.** Ожидание: события до неё доставлены, хвост приходит как `Event::UnknownRecord`, опрос продолжается. Тест в Task 14.
4. **Параллельные вызовы методов из нескольких задач, пока идёт `run`.** Ожидание: всё сериализуется через актор, нет дедлока и блокировки через `.await`. Тест в Task 14.
5. **Обрезанные или испорченные тела записей и кадров.** Ожидание: ошибка, а не паника, на любом префиксе любой фикстуры. Тест в Task 8.

---

## Карта файлов

```
rust/
  Cargo.toml  LICENSE  README.md  .gitignore(target)
  src/lib.rs                      pub API re-exports, crate docs (doctest from spec §5.3)
  src/error.rs                    Error, Result
  src/testutil.rs                 #[cfg(test)] fixture loader (hex / hex.gz / xml.gz)
  src/model/mod.rs  decimal.rs  timestamp.rs  symbol.rs  event.rs  bytes_b64.rs
  src/model/{alltrade,candle,client,clienttrade,dictionary,limits,margin,message,news,option,
             order,portfolio,position,quotation,quote,rps,secinfo,security,stoporder,tick,trade,
             transaction}.rs
  src/crypto/mod.rs  gost.rs  tables.rs
  src/wire/mod.rs  codec.rs  frame.rs
  src/records/mod.rs (= records.go)  + one file per native/records/*.go
  src/session/mod.rs  login.rs  requests.rs  transact.rs  recover.rs  errortable.rs  changepwd.rs
             history.rs  inquireut.rs  limits.rs  makecondown.rs  margin.rs  news.rs  options.rs
             portfolio.rs  secspec.rs  ticks.rs  actor.rs
  src/transport.rs                DialFn, AsyncStream
  src/testserver.rs               #[cfg(any(test, feature = "testserver"))]
  src/client/mod.rs (= client.go) accounts.rs history.rs margin.rs news.rs options.rs orders.rs
             password.rs portfolio.rs positions.rs rps.rs secinfo.rs service.rs stoporders.rs
             subscribe.rs ticks.rs security.rs (= xmlcompat/security.go) recover.rs
             events/{mod,alltrade,candles,clienttrade,margin,message,news,options,order,quotation,
                     quotes,secparam,stoporder,ticks}.rs
  tests/common/mod.rs             fixture loader + testserver presets (startup-demo, main1-demo)
  tests/client_*.rs  recover.rs  golden.rs  live.rs
  testdata/golden/*.json          generated by native/rustgolden_test.go
native/rustgolden_test.go         Go golden generator (RUSTGOLDEN=update|check)
Makefile                          + rust-verify, rust-golden
.github/workflows/rust-test.yml  rust-release.yml
```

---

### Task 1: Каркас crate, `Decimal`, `Timestamp`, `Symbol`, Makefile и CI

**Files:**
- Create: `rust/Cargo.toml`, `rust/LICENSE` (копия `LICENSE`), `rust/README.md` (заголовок + «в разработке»), `rust/.gitignore` (`/target`), `rust/src/lib.rs`, `rust/src/model/{mod,decimal,timestamp,symbol}.rs`
- Create: `.github/workflows/rust-test.yml`
- Modify: `Makefile` (цель `rust-verify`, в `.PHONY`)
- Test: юнит-тесты в `decimal.rs`, `timestamp.rs`

**Interfaces:**
- Produces:
  - `pub struct Decimal { pub units: i64, pub scale: u8 }`: `impl Display` (формат DLL, как Go `Decimal.String`), `fn to_f64(self) -> f64`, `Copy, Eq, Hash, Default`. Serde (feature) — как структура `{units, scale}`.
  - `pub struct Timestamp(i64)` — наносекунды Unix, UTC: `fn from_unix_nanos(i64)`, `fn unix_nanos(self) -> i64`, `fn from_civil(y, mo, d, h, mi, s, nanos) -> Self`, `impl Display` в формате Go `time.RFC3339Nano` (`2026-01-02T10:00:00.5Z`, дробная часть без хвостовых нулей, без неё при нуле). Нулевое Go-время (`0001-01-01T00:00:00Z`) — константа `Timestamp::ZERO`. Serde — строкой Display.
  - `pub struct Symbol { pub board: String, pub sec_code: String }`, `Display` как `BOARD:CODE`, `Eq + Hash + Ord`.
  - `Cargo.toml`: `name = "txmlconnector-native"`, `version = "0.1.0"`, `license = "MIT"`, `repository = "https://github.com/kmlebedev/txmlconnector-native"`, `description = "Pure Rust TRANSAQ (Finam) native client, wire-compatible with txmlconnector64.dll"`, `keywords = ["transaq", "finam", "trading", "moex", "connector"]`, `categories = ["api-bindings", "network-programming", "finance"]`, `readme = "README.md"`, `include = ["src/**", "README.md", "LICENSE", "Cargo.toml"]`, `[features] serde = ["dep:serde"]`, `testserver = []`. Dev-dependency на сам crate с `features = ["serde", "testserver"]` (`txmlconnector-native = { path = ".", features = [...] }`).
  - Makefile `rust-verify`: `cd rust && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && cargo test --all-features && cargo publish --dry-run --allow-dirty`. Шаг `rust-golden` добавляется в Task 18.

- [ ] **Step 1: перенести тесты `TestDecimalString`, `TestDecimalFloat64`** (`native/model/decimal_test.go`) в `decimal_string`, `decimal_float64` с теми же таблицами. Написать `timestamp_rfc3339_nano`: `from_unix_nanos(0)` → `1970-01-01T00:00:00Z`; `from_civil(2026,1,2,10,0,0,500_000_000)` → `2026-01-02T10:00:00.5Z`; `ZERO` → `0001-01-01T00:00:00Z`.
- [ ] **Step 2:** `cd rust && cargo test` — FAIL (нет типов).
- [ ] **Step 3: реализовать** `Decimal`, `Timestamp` (civil↔days по алгоритму Howard Hinnant, без зависимостей), `Symbol`; `lib.rs` с `#![warn(missing_docs)]`, `pub mod model`.
- [ ] **Step 4:** `make rust-verify` — PASS (dry-run публикации тоже проходит).
- [ ] **Step 5: CI** `rust-test.yml`: `on: push/pull_request`, `paths: rust/**, native/**, Makefile, .github/workflows/rust-test.yml`; матрица `ubuntu-latest`, `macos-latest`; `dtolnay/rust-toolchain@stable` с `rustfmt, clippy`; `actions/setup-go@v5` (`go-version-file: go.mod`); шаг `make rust-verify`.
- [ ] **Step 6: Commit** `feat(rust): scaffold crate with Decimal, Timestamp and Symbol`

### Task 2: Остальные типы `model` и `Event`

**Files:**
- Create: `rust/src/model/*.rs` по одному на каждый Go-файл `native/model/*.go` (список в карте), `rust/src/model/event.rs`, `rust/src/model/bytes_b64.rs`
- Test: юнит-тесты в `event.rs`

**Interfaces:**
- Consumes: `Decimal`, `Timestamp`, `Symbol` (Task 1).
- Produces:
  - Каждый Go-тип `model.X` → `pub struct X` / newtype с полями в `snake_case` и теми же типами: `Decimal` → `Decimal`, `time.Time` → `Timestamp`, `time.Duration` → `std::time::Duration` (serde: целые наносекунды, как Go JSON), `[]byte` → `Vec<u8>` (serde через `bytes_b64`, base64 standard, как Go JSON), `*T` → `Option<T>`, `[]T` → `Vec<T>`, `map[K]V` → `BTreeMap<K, V>`.
  - `#[cfg_attr(feature = "serde", derive(serde::Serialize))]` на каждом типе; `Debug, Clone, PartialEq` на каждом.
  - `pub enum Event` — по варианту на каждую реализацию Go-интерфейса `model.Event` (`grep -n "isEvent()" native/model/*.go`). Имя варианта = имя Go-типа (`Trade`, `ServerStatus`, `UnknownRecord`, `SecuritiesAdded`, …). Serde — externally tagged (`{"Trade": {...}}`).
  - `pub struct TransactionId(pub i64)` (Go `model.TransactionID`).

- [ ] **Step 1: тест `event_json_shape`:** `serde_json::to_value(Event::ServerStatus(ServerStatus{connected:true, recover:false, err:String::new()}))` == `{"ServerStatus":{"connected":true,"recover":false,"err":""}}`. Тест `bytes_and_duration_json`: `UnknownRecord{tag:0x7f, offset:3, payload:vec![1,2,3]}` → `payload == "AQID"`; `Duration::from_millis(1)` → `1000000`.
- [ ] **Step 2:** `cargo test --features serde model::` — FAIL.
- [ ] **Step 3: перенести типы** из всех `native/model/*.go`, doc-комментарии переводятся вместе с полями.
- [ ] **Step 4:** `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port native/model types and Event`

### Task 3: `crypto` — ГОСТ 28147-89 (профиль 0)

**Files:**
- Create: `rust/src/crypto/{mod,gost,tables}.rs` (← `native/cryptoprofile/*`)

**Interfaces:**
- Produces (`pub(crate)`): `const KEY_SIZE: usize = 32`, `const SYNC_SIZE: usize = 8`; `struct Cipher`; `Cipher::new(key: &[u8]) -> Result<Cipher, crypto::Error>`; `fn gamma(&self, sync: [u8; 8], buf: &mut [u8])`; `fn cfb_encrypt(&self, sync: [u8; 8], buf: &mut [u8])`; `fn cfb_decrypt(&self, sync: [u8; 8], buf: &mut [u8])` (на месте, как Go с `dst == src`); `fn password_key(password: &str) -> Vec<u8>` (через `sha1`).

- [ ] **Step 1: перенести тесты** `password_proof_matches_dll`, `gamma_is_involution`, `cfb_round_trip_in_place`, `password_key_length` с векторами из `native/cryptoprofile/gost_test.go`.
- [ ] **Step 2:** `cargo test crypto::` — FAIL.
- [ ] **Step 3: перенести** `gost.go`, таблицы S-box из `tables.go` байт в байт.
- [ ] **Step 4:** `cargo test crypto::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port GOST crypto profile`

### Task 4: `wire` — кадры, CRC, упакованные целые; загрузчик фикстур

**Files:**
- Create: `rust/src/wire/{mod,codec,frame}.rs`, `rust/src/testutil.rs`

**Interfaces:**
- Consumes: `crypto::Cipher` (Task 3).
- Produces (`pub(crate)`):
  - Константы `HEADER_SIZE = 8`, `MAX_PAYLOAD = 0xfff0`, `CLIENT_BUFFER_SIZE = 65512`, `KIND_MASK/KIND_REQUEST/KIND_REPLY/KIND_BYE/FLAG_PLAIN` со значениями из `frame.go`.
  - `enum Direction { ClientToServer, ServerToClient }`; `struct Frame { flags: u8, typ: u8, seq: i32, payload: Vec<u8> }` с полями и `kind()` как в Go (точный набор полей — по `frame.go`).
  - `struct Keys`; `Keys::new(key, sync) -> Result<Keys>`; `Keys::default_keys()`; `fn encode(&self, dir, &Frame) -> Result<Vec<u8>>`; `async fn decode<R: AsyncRead + Unpin>(&self, dir, r: &mut R) -> Result<Frame>`; синхронный `fn decode_bytes(&self, dir, buf: &[u8]) -> Result<(Frame, usize)>` для тестов и testserver.
  - `fn crc16(b: &[u8]) -> u16`.
  - `enum wire::Error { HeaderCrc, PayloadCrc { frame: Frame }, TooLarge, Truncated, Io(io::Error) }`.
  - `struct Writer` (`byte`, `uint16`, `string(s, max)`, `raw`, `int32`, `int64` упакованные, `into_bytes`) и `struct Reader<'a>` (`len`, `remaining`, `skip`, `byte`, `uint16`, `raw`, `string(max)`, `int32`, `int64`) — один к одному с `codec.go`, ошибки `wire::Error::Truncated`.
  - `testutil::fixture(rel: &str) -> Vec<u8>`: читает `../native/<rel>`, при `.gz` распаковывает, hex-декодирует после trim. `testutil::fixture_text(rel) -> String` для `.xml`/`.xml.gz`.

- [ ] **Step 1: перенести 8 тестов** `native/wire/*_test.go` (`crc16`, `encode_matches_captured_requests`, `decode_reply_accepted_by_dll`, `decode_rejects_corruption`, `packed_int_matches_dll`, `packed_int_round_trip`, `string_limits`, `encode_server_plain_payload`) с теми же hex-векторами.
- [ ] **Step 2:** `cargo test wire::` — FAIL.
- [ ] **Step 3: перенести** `codec.go`, `frame.go`; `decode` читает ровно заголовок и затем ровно payload (`read_exact`).
- [ ] **Step 4:** `cargo test wire::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port wire framing and codec`

### Task 5: `records` (1/3) — разбиение `RQ_MAIN`, startup, каталог, сделки

**Files:**
- Create: `rust/src/records/mod.rs` (← `records.go`), `startup.rs`, `security.rs`, `catalog.rs`, `alltrade.rs`

**Interfaces:**
- Consumes: `wire::Reader`, `model::*`.
- Produces (`pub(crate)`):
  - Константы тегов (`TAG_ALL_TRADE = 0x08`, …) и таблицы `SIZED_TAGS`, `ATTR_TAGS` как в `records.go`.
  - `struct Record { tag: u8, body: Vec<u8> }`; `fn records(p: &[u8]) -> (Vec<Record>, Option<RecordsError>)`, где `enum RecordsError { Unknown { tag: u8, offset: usize }, Malformed(String) }`. Записи до ошибки возвращаются всегда, как в Go.
  - `fn trade_date(&Record) -> Result<i64>`; `fn parse_startup(p) -> Result<model::Startup>` (cp1251 через `encoding_rs::WINDOWS_1251`); `struct SecNew` + `parse_sec_new`; `struct Catalog` с методами Go-`Catalog` (`new`, `startup`, `apply`, `apply_mutations`, `add_security`, `len`, `trade_date`, `security`, `board`, `board_by_code`, `lookup`, `decimals`, `since`, `list`, `drain_pending`, `trade`); `parse_all_trade`; `struct TradeDedup` (`fresh`, `fresh_symbol`).

- [ ] **Step 1: перенести тесты** `records_test.go`, `startup_test.go`, `security_test.go`, `catalog_test.go`, `alltrade_test.go` (имена в `snake_case`, фикстуры через `testutil::fixture("records/testdata/…")`).
- [ ] **Step 2:** `cargo test records::` — FAIL.
- [ ] **Step 3: перенести код** Go-файлов этих тестов.
- [ ] **Step 4:** `cargo test records::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port record splitter, startup and catalog`

### Task 6: `records` (2/3) — счета, заявки, стопы, сделки клиента, лимиты, портфели, маржа, РПС

**Files:**
- Create: `rust/src/records/{client,order,stoporder,clienttrade,limits,portfolio,margin,margintemplate,rps}.rs`

**Interfaces:**
- Consumes: Task 5.
- Produces (`pub(crate)`): Rust-аналоги каждой экспортируемой функции и типа этих Go-файлов (`parse_client_new`, `client_type_name`, `currency_name`, `parse_client_asset`, `parse_overnight`, `parse_union`, `parse_union_category`, `parse_client_trade` + `ClientTrade::event(&Catalog)`, `parse_client_limits(payload, flags, newer_server)`, `parse_sec_mkt_permit`, `parse_margin_pos_reply`, `parse_margin_pos_list_reply`, `parse_sec_rate`, `parse_margin_template`, заявки и стопы по `order.go`/`stoporder.go`, РПС по `rps.go`, портфели по `portfolio.go`).

- [ ] **Step 1: перенести тесты** `client_test.go`, `order_test.go`, `stoporder_test.go`, `clienttrade_test.go`, `limits_test.go`, `portfolio_test.go`, `margin_test.go`, `margintemplate_test.go`, `rps_test.go`. Проверки против `*-dll.xml` в этих тестах переносятся как проверки типизированных полей, значения берутся из того же XML (ожидаемые числа и строки выписываются в тест).
- [ ] **Step 2:** `cargo test records::` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** `cargo test records::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port account, order and margin records`

### Task 7: `records` (3/3) — рыночные данные, новости, опционы, прочее

**Files:**
- Create: `rust/src/records/{quotation,quote,ticks,candles,secparam,secinfo,news,message,options,misc}.rs`

**Interfaces:**
- Consumes: Task 5.
- Produces (`pub(crate)`): аналоги экспортов этих Go-файлов, в том числе `parse_candles` → `Candles`, `Candles::event(&Catalog, bias: Duration) -> model::Candles`, `combine_candles(parts, &Catalog, bias)`, `parse_edp_rate`, парсеры котировок, стакана, тиков, `secparam`, `secinfo`, новостей, сообщений `0x0f`, опционов.

- [ ] **Step 1: перенести тесты** `quotation_test.go`, `quote_test.go`, `ticks_test.go`, `candles_test.go`, `secparam_test.go`, `secinfo_test.go`, `news_test.go`, `message_test.go`, `options_test.go`, `misc_test.go`. В том числе `full_live_session_has_no_unknown_records` и `e07_tail_has_no_unknown_records` на `main1-demo.hex.gz`, `misc-live.hex.gz`, `e07-tail-live.hex.gz`. `oracle_test.go` не переносится: его покрывает Task 18.
- [ ] **Step 2:** `cargo test records::` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** `cargo test records::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port market-data, news, options and misc records`

### Task 8: Устойчивость разбора к обрезанным данным (Review Focus 5)

**Files:**
- Create: `rust/src/records/robust_tests.rs` (`#[cfg(test)] mod`)

**Interfaces:**
- Consumes: Tasks 4–7.

- [ ] **Step 1: тест `records_never_panic_on_truncated_input`:** для каждого `*.hex`/`*.hex.gz` из `native/records/testdata` и каждой длины префикса `0..=len` (для файлов > 64 КиБ — шаг 97 байт) вызвать `records(prefix)` и каждый `parse_*` из Tasks 5–7 на каждом теле. Утверждение: нет паники (`std::panic::catch_unwind` вокруг вызова, `assert!(r.is_ok())`). Тест `decode_never_panics_on_truncated_frame`: каждый префикс кадров из тестов `wire` в `decode_bytes` даёт `Err`, а не панику.
- [ ] **Step 2:** `cargo test robust` — если паника есть, тест падает с именем файла и длиной.
- [ ] **Step 3: исправить** найденные места: индексацию заменить на `get`/`Reader`. Каждое исправление сверить с Go: где Go тоже паникует, отметить в `docs/protocol/coverage.md` как расхождение «Go паникует» (I).
- [ ] **Step 4:** `cargo test robust` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `test(rust): records and frames never panic on truncated input`

### Task 9: `session` (1/2) — логин, `Conn`, базовые запросы, таблицы ошибок

**Files:**
- Create: `rust/src/session/{mod,login,requests,errortable}.rs`, `rust/src/error.rs`

**Interfaces:**
- Consumes: `wire`, `crypto`, `records::parse_startup`.
- Produces:
  - `pub struct ClientInfo`, `pub struct Info`, `pub struct VersionInfo` — поля как в `login.go` (публичные). `pub(crate) struct Config`.
  - `pub(crate) struct Conn<S: AsyncRead + AsyncWrite + Unpin + Send>`: `async fn login(stream: S, cfg: &Config) -> Result<(Conn<S>, Info)>`; `async fn request(&mut self, typ: u8, payload: &[u8]) -> Result<Vec<u8>>` (с `request_timeout`; по таймауту тип добавляется в `abandoned` и возвращается `Error::Timeout`); `async fn send_only(&mut self, typ, payload)` (для `Logout`); `fn set_request_timeout(&mut self, Duration)`; `fn last_seq(&self) -> i32`; `fn sid(&self) -> u8`; `async fn close(self)`. Пропуск поздних ответов — по `readReply` в `login.go`.
  - Чистые функции: `login_payload(login)`, `pwd_payload(&Cipher, challenge, &ClientInfo)`, `session_keys(password, reply) -> Result<(Info, Keys)>`, `login_error_text(code)`, `internal_error_text(code)`, `format_internal_error(code)`, `transaction_error_text(code)`.
  - Запросы (`requests.go`): `time() -> ServerTime`, `startup() -> Vec<u8>`, `main() -> MainReply`, `logout()`, `subscribe(&[SubscribeItem])` + `subscribe_payload`; константы типов `RQ_*`, как в Go.
  - `pub enum Error` (crate root, `thiserror`, `#[non_exhaustive]`): `Login { code: i32, text: String }`, `Bye { reason: String }`, `Timeout`, `OutcomeUnknown { transaction_id: TransactionId }`, `Transaction { code: u8, message: String }`, `ServerText(String)`, `NotSameServer`, `IncorrectRelogin`, `IncorrectRecover`, `RecoveryTimeout(Box<Error>)`, `ChangePasswordFatal`, `Unsupported(String)`, `InvalidArgument(String)`, `Closed`, `Handler(Box<dyn std::error::Error + Send + Sync>)`, `Protocol(String)`, `Io(#[from] io::Error)`. `pub type Result<T> = std::result::Result<T, Error>`. Тексты `Display` — как Go `Error()`.

- [ ] **Step 1: перенести тесты** `login_test.go` (6), `errortable_test.go`, `requests_test.go` (4), `abandoned_test.go`. Сетевые тесты гоняют `Conn` поверх `tokio::io::duplex` с записанными ответами из Go-тестов.
- [ ] **Step 2:** `cargo test session::` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** `cargo test session::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port session login and base requests`

### Task 10: `session` (2/2) — транзакции, восстановление сессии и остальные запросы

**Files:**
- Create: `rust/src/session/{transact,recover,changepwd,history,inquireut,limits,makecondown,margin,news,options,portfolio,secspec,ticks}.rs`

**Interfaces:**
- Consumes: Task 9.
- Produces (`pub(crate)`):
  - `struct TxKind(u8)` с константами `transact.go`; `async fn transact(&mut self, kind: TxKind, body: &[u8]) -> Result<TransactionId>`. Если кадр записан, а ответа нет (таймаут или EOF), возвращается `Error::OutcomeUnknown { transaction_id }`; повтора нет. `async fn transactions_in_progress() -> Result<Vec<TransactionId>>`.
  - `async fn restore<S>(&mut self, stream: S, login: &str) -> Result<()>` + `relogin_payload`, `recover_payload`, `parse_relogin_reply`.
  - Остальные функции и методы — аналоги экспортов соответствующих Go-файлов (`change_password_payload`, `parse_change_password_reply`, `history_ext_payload`, `inquire_ut_payload`, `client_limits_request`, `make_cond_own`, `option_families_payload`, `family_strikes_payload`, `family_options_payload`, `certain_options_payload`, `options_reply`, `sec_spec_request`, `ticks_payload` …).

- [ ] **Step 1: перенести тесты** `transact_test.go` (5, включая `new_order_lost_reply_is_uncertain`), `recover_test.go` (4), `recover_race_test.go`, `changepwd_test.go` (4), `history_test.go`, `inquireut_test.go` (2), `options_test.go` (4), `portfolio_test.go`, `secspec_test.go`, `ticks_test.go` на фикстурах `native/session/testdata` и `native/records/testdata/transact-*`.
- [ ] **Step 2:** `cargo test session::` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** `cargo test session::` — PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port transactions, recover and session requests`

### Task 11: `testserver`

**Files:**
- Create: `rust/src/testserver.rs` (← `native/testserver/testserver.go`), `rust/src/transport.rs`, `rust/tests/common/mod.rs`

**Interfaces:**
- Consumes: `wire`, `session` (константы, `session_keys`-совместимый ответ RQ_PWD).
- Produces (публично под feature `testserver`, в rustdoc помечено «unstable, not covered by semver»):
  - `pub struct Server` с публичными полями Go-`Server`: `startup`, `snapshot`, `after_subscribe`, `main_delay`, `protocol`, `session_timeout`, `sid`, `ticks_reply`, `history_parts`, `sec_spec`, `sec_spec_error`, `relogin_token`, `relogin_sid`, `password`. Поля задаются до первого `dial`, как в Go.
  - `Server::new() -> Arc<Server>` (значения по умолчанию как в Go `New`); `fn dialer(self: &Arc<Self>) -> DialFn` (транспорт — `tokio::io::duplex(1 << 20)`, сервер обслуживает в `tokio::spawn`); `fn drop_connections(&self)`; `fn set_main_delay(&self, Duration)`; `fn queue_main(&self, payload: Vec<u8>)`; `fn handle(&self, typ: u8, f: impl Fn(&[u8]) -> (u8, Vec<u8>) + Send + Sync + 'static)`; `fn requests(&self) -> Vec<RequestFrame>` (`pub struct RequestFrame { pub typ: u8, pub payload: Vec<u8> }`); `fn logouts(&self) -> usize`. Протокольные ошибки сервера копятся в `fn errors(&self) -> Vec<String>`, тесты проверяют, что список пуст (в Go вместо этого `t.Errorf`).
  - `rust/src/transport.rs`: `pub type DialFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = io::Result<Box<dyn AsyncStream>>> + Send>> + Send + Sync>`; `pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}` с blanket impl; реэкспорт из корня crate.
  - `tests/common`: `fixture(rel)`, `TEST_LOGIN = "TESTLOGIN"`, `TEST_PASSWORD` (значение `testPassword` из Go-тестов), `new_run_server() -> Arc<Server>` (startup `records/testdata/startup-demo.hex`, snapshot `records/testdata/main1-demo.hex.gz`, как `newRunServer` в Go).

- [ ] **Step 1: тест `testserver_login_and_main`** (в `testserver.rs`): `session::Conn::login` поверх `dialer()` проходит, `startup()` возвращает `startup`, первый `main()` — `snapshot`, `requests()` содержит RQ_LOGIN, RQ_PWD, RQ_STARTUP, RQ_MAIN в этом порядке, `errors()` пуст.
- [ ] **Step 2:** `cargo test --features testserver testserver` — FAIL.
- [ ] **Step 3: перенести** `testserver.go`.
- [ ] **Step 4:** PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): port testserver`

### Task 12: Актор соединения и семантика отмены (Review Focus 1)

**Files:**
- Create: `rust/src/session/actor.rs`

**Interfaces:**
- Consumes: `Conn` (Tasks 9–10).
- Produces (`pub(crate)`):
  - `struct ConnHandle` (`Clone`): `async fn request(&self, typ: u8, payload: Vec<u8>) -> Result<Vec<u8>>`, `async fn transact(&self, kind: TxKind, body: Vec<u8>) -> Result<TransactionId>`, `async fn send_only(&self, typ, payload)`, `async fn restore(&self, stream: Box<dyn AsyncStream>, login: String) -> Result<()>`, `async fn close(&self)`, `fn last_seq(&self) -> i32`, `fn sid(&self) -> u8`. Плюс типизированные обёртки над запросами Tasks 9–10 с теми же именами.
  - `fn spawn(conn: Conn<Box<dyn AsyncStream>>) -> ConnHandle`: задача читает `mpsc::Receiver<Command>`, где у каждой команды есть `oneshot::Sender<Result<…>>`.
  - Правила:
    1. Перед записью кадра актор проверяет `tx.is_closed()`. Если вызывающий уже ушёл, команда снимается и ничего не пишется.
    2. Начатый обмен всегда завершается. Результат отправляется в `oneshot`, а если вызывающего нет, отбрасывается.
    3. Таймаут ответа отрабатывает `Conn` (`abandoned`, Task 9). Для `transact` это `OutcomeUnknown`.
    4. Блокировок через `.await` нет: актору мьютекс не нужен.

- [ ] **Step 1: тесты в `actor.rs`** (поверх `testserver`):
  - `drop_before_write_sends_nothing`: сервер с `main_delay = 200ms`; запустить `request(RQ_MAIN)`, сразу поставить в очередь второй `request(RQ_TIME)` и бросить его future до завершения первого. Утверждение: `requests()` не содержит RQ_TIME.
  - `drop_after_write_keeps_stream_in_sync`: `handle(RQ_TIME)` отвечает через 300 мс; вызвать `request(RQ_TIME)` под `tokio::time::timeout(50ms)` (истекает), затем `request(RQ_STARTUP)`. Утверждение: второй вызов возвращает `startup`, а не ответ RQ_TIME.
  - `transact_timeout_is_outcome_unknown_without_retry`: сервер не отвечает на RQ_TRANSACT; `request_timeout = 100ms`. Утверждения: `transact(...)` возвращает `Err(Error::OutcomeUnknown { transaction_id })`, где `transaction_id` равен id, записанному в payload; `requests()` содержит ровно один RQ_TRANSACT; следующий `request(RQ_TIME)` успешен.
- [ ] **Step 2:** `cargo test --features testserver actor` — FAIL.
- [ ] **Step 3: реализовать** `actor.rs`.
- [ ] **Step 4:** PASS (запустить 20 раз подряд: `for i in $(seq 20); do cargo test -q --features testserver actor || break; done`); `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): connection actor with Go-compatible cancellation`

### Task 13: `Client` (1/3) — dial, загрузка, конфигурация, сервисные методы

**Files:**
- Create: `rust/src/client/{mod,service,accounts,security}.rs` (← `client.go`, `client_service.go`, `client_accounts.go`, `xmlcompat/security.go`)
- Test: `rust/tests/client_service.rs`

**Interfaces:**
- Consumes: `ConnHandle` (Task 12), `records::Catalog`, `testserver` (Task 11).
- Produces (публично):
  - `pub struct ClientConfig` — поля `ClientConfig` из `client.go` в `snake_case`, `Default`. `dial: Option<DialFn>` (по умолчанию `TcpStream::connect`); `on_login: Option<Arc<dyn Fn(&Info, Duration, Duration) + Send + Sync>>`; `on_dictionaries: Option<Arc<dyn Fn(&model::Startup) + Send + Sync>>`; `on_securities: Option<Arc<dyn Fn(&[model::Security]) + Send + Sync>>` (отличие от Go: отдаются `model::Security`, потому что `records::SecNew` закрыт); `on_load_event: Option<Arc<dyn Fn(&[Event]) + Send + Sync>>`. Ручной `impl Debug` показывает `password: "***"`.
  - `pub struct Client` (`Clone`, внутри `Arc<Inner>`; состояние — `std::sync::Mutex<State>` с полями Go-`Client`).
  - `Client::dial(cfg) -> Result<Client>` — логика `Dial` и `load` из `client.go`, включая нормализацию таймаутов (`normalizeRequestTimeout`, `effectiveSessionTTL` из `recover.go`) и `languageTrailer` (`"ru"` → 0, `"en"` → 1, иначе `Error::InvalidArgument`).
  - Аксессоры: `info() -> Info`, `server_tz() -> String`, `stats() -> Stats`, `markets() -> Vec<Market>`, `server_id() -> i32`, `securities() -> Vec<model::Security>` (замена Go `Catalog()`), `symbol_by_board`, `symbol_by_market`, `symbol_by_sec_id`, `wall_time(&Trade) -> Timestamp`, `accounts()`, `money_positions()`, `sec_positions()`, `overnight()`, `unions()`.
  - `async fn server_time_difference(&self) -> Result<TimeDiff>`, где `pub struct TimeDiff { pub negative: bool, pub abs: Duration }`: Go-`time.Duration` бывает отрицательным, а `std::time::Duration` — нет.
  - `async fn logout(&self) -> Result<()>`, `async fn close(&self) -> Result<()>`.
  - `pub(crate) fn security_of(startup: &model::Startup, sec: &records::SecNew) -> model::Security` (← `xmlcompat.Security`).

- [ ] **Step 1: тесты** `tests/client_service.rs`, перенесённые из `client_service_test.go` (без Connector-тестов): `server_time_difference`, `connect_language_trailer`, `server_time_difference_local_wall`, `session_timeout_normalization`, `request_timeout_normalization`, `session_timeout_override`, `run_rq_delay_default`. Плюс:
  - `dial_loads_demo_catalog`: `new_run_server()`, `Client::dial` → `securities().len() == 499`, `server_tz() == "Russian Standard Time"`;
  - `client_config_debug_redacts_password`: `format!("{:?}", cfg)` не содержит `TEST_PASSWORD`.
- [ ] **Step 2:** `cargo test --all-features --test client_service` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): Client dial, load and service methods`

### Task 14: `Client` (2/3) — `poll`/`run`, события, подписки (Review Focus 3, 4)

**Files:**
- Create: `rust/src/client/{subscribe}.rs`, `rust/src/client/events/*.rs` (← `events*.go`)
- Test: `rust/tests/client_run.rs`

**Interfaces:**
- Consumes: Task 13.
- Produces:
  - `pub struct RunOptions { pub rq_delay: Duration }` (+ остальные поля Go-`RunOptions`).
  - `async fn poll(&self) -> Result<(Vec<Event>, bool)>`.
  - `async fn run<F>(&self, opts: RunOptions, handler: F) -> Result<()> where F: FnMut(Vec<Event>) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> + Send`. Ошибка обработчика возвращается как `Error::Handler`. Пустые пачки обработчику не передаются, как в Go.
  - `pub struct Subscription { pub all_trades, pub quotations, pub quotes: Vec<Symbol> }` (поля как в Go); `subscribe`, `unsubscribe`, `subscribe_all_trades(&[Symbol])`, `unsubscribe_all_trades(&[Symbol])`.
  - Преобразование «записи → события» по `events*.go`, порядок событий внутри пачки — порядок на проводе. `SecuritiesAdded` — по `securitiesAdded()`.

- [ ] **Step 1: тесты** `tests/client_run.rs`: `client_all_trades` (из `TestClientAllTrades`: `after_subscribe = alltrades-inject1.hex`, подписка SBER+GAZP, проверка сделок и полезной нагрузки RQ_SUBSCRIBE как в Go), `run_reports_unknown_record` (Review Focus 3: payload = `alltrades-inject2.hex` + `[0x7f,1,2,3]`; сделки доставлены, затем `Event::UnknownRecord { tag: 0x7f, payload: [0x7f,1,2,3], .. }`, следующий опрос продолжается), `concurrent_requests_during_run` (Review Focus 4: пока идёт `run`, 8 задач по 10 раз вызывают `server_time_difference`; всё завершается за 10 с под `tokio::time::timeout`, ошибок нет), `run_reports_securities_added` (← `client_securities_test.go`), `subscribe_masks_match_dll`, `subscribe_quotes_mask`, `subscribe_unknown_sec_id_is_accepted` (← `client_subscribe_test.go`), `client_trades_filter`, `client_trades_multi` (← `client_trades_test.go`).
- [ ] **Step 2:** `cargo test --all-features --test client_run` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): Client poll, run, events and subscriptions`

### Task 15: `Client` — восстановление сессии (Review Focus 2)

**Files:**
- Create: `rust/src/client/recover.rs` (← `native/recover.go`)
- Test: `rust/tests/recover.rs`

**Interfaces:**
- Consumes: Tasks 12–14 (`ConnHandle::restore`).
- Produces: `async fn reconnect(&self) -> Result<()>`. Внутри: `recover`, `short_recover`, `relogin`, `resubscribe` и классификация ошибок (`is_transport_error`, `is_fatal_recover_error`) по Go. События `Event::ServerStatus` — в том порядке, который описан в комментарии Go-`ServerStatus`. После неудачи — `Error::RecoveryTimeout(cause)`.

- [ ] **Step 1: тесты** `tests/recover.rs`: `recover_resubscribes_by_symbol`, `recover_strict_sid`, `recover_short_path_keeps_session`, `recover_fatal_classification` (← `recover_test.go`, без Connector-теста). Плюс `drop_mid_run_reports_recover_then_connected`: `run` идёт, `srv.drop_connections()`; обработчик видит `ServerStatus{recover:true}`, затем `ServerStatus{connected:true}`; после восстановления повтор той же `alltrades-inject1.hex` не даёт дублей сделок. И `recovery_window_expires`: `session_timeout = 20`, сервер отвергает RQ_RELOGIN и RQ_PWD; под `tokio::time::pause()` после 20 с — `ServerStatus{connected:false, err != ""}` и `run` возвращает `Err(Error::RecoveryTimeout(_))`.
- [ ] **Step 2:** `cargo test --all-features --test recover` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** PASS (20 прогонов подряд); `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): session recovery in Client`

### Task 16: `Client` — заявки, стоп-заявки, РПС/РЕПО, смена пароля

**Files:**
- Create: `rust/src/client/{orders,stoporders,rps,password}.rs`
- Test: `rust/tests/client_orders.rs`

**Interfaces:**
- Consumes: Tasks 12–14.
- Produces (все возвращают `Result`; тип транзакции — `TransactionId`): `new_order(model::NewOrder)`, `cancel_order(TransactionId)`, `move_order(model::MoveOrder)`, `make_ord_own(u64)`, `orders() -> Vec<model::Order>`, `new_stop_order(model::NewStopOrder)`, `new_cond_order(model::NewCondOrder)`, `cancel_stop_order(TransactionId)`, `new_rps_order(model::NewRPSOrder)`, `new_repo_order(model::NewRepoOrder)`, `new_mrepo_order(model::NewRepoOrder)`, `cancel_neg_deal(TransactionId)`, `cancel_report(i64)`, `new_report(i64, &str)`, `change_password(&str, &str)`. Проверки аргументов и тексты ошибок — как в Go.

- [ ] **Step 1: тесты** (payload сверяется с hex-фикстурами `transact-*-payload.hex` и `rps-transact-*.hex`, как в Go): `new_order_payload_matches_dll`, `cancel_order_payload_matches_dll`, `new_order_price_scale`, `order_foreign_client_filtered`, `transaction_error_messages`, `new_order_rejects_unsupported_flags`, `new_order_exp_date_rejected`, `new_order_hidden_rejected`, `move_order_payload_matches_s`, `cancel_stop_order_payload_matches_dll`, `new_stop_order_payload_matches_dll`, `new_cond_order_payload_matches_dll`, `stop_order_leg_payloads`, `new_cond_order_condition_types`, `stop_order_decode_filter`, `rps_payloads`, `rps_errors`, `repo_order_fields_payload`, `change_password_reply_errors`, `change_password_local_errors`, `change_password_empty_reply_fatal`, `conn_change_password_malformed_end_to_end`. Каждый тест, который отправляет транзакцию, проверяет, что `requests()` содержит ровно один RQ_TRANSACT.
- [ ] **Step 2:** `cargo test --all-features --test client_orders` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): Client orders, stop orders, RPS/REPO and password change`

### Task 17: `Client` — история, тики, secinfo, позиции и лимиты, портфели, маржа, новости, опционы

**Files:**
- Create: `rust/src/client/{history,ticks,secinfo,positions,portfolio,margin,news,options}.rs`
- Test: `rust/tests/client_data.rs`

**Interfaces:**
- Consumes: Tasks 12–15.
- Produces: `pub struct HistoryRequest` (поля Go) и `history(HistoryRequest) -> Result<model::Candles>`; `start_history(HistoryRequest) -> tokio::task::JoinHandle<Result<model::Candles>>` (замена `StartHistory` с `onDone`); `pub struct TickRequest`, `subscribe_ticks(bool, &[TickRequest])`, `poll_ticks(bool, &[TickRequest]) -> Vec<model::Tick>`; `securities_info(&[Symbol])`; `get_forts_positions(&str) -> (Vec<FortsPosition>, Option<FortsMoney>)`; `client_limits(&str)`; `portfolio_tplus`, `portfolio_mct`, `mc_portfolio(MCPortfolioRequest)`, `united_portfolio(&str, &str)`, `united_equity(&str)`, `united_go(&str)`; `max_buy_sell_tplus(&str, &[Symbol])`, `max_buy_sell(&str, &str, &[Symbol])`, `client_sec_permissions(&str, Symbol)`, `client_sec_permissions_union(&str, Symbol)`; `old_news(i32)`, `news_body(i64) -> model::NewsBody`; `option_families(Symbol)`, `family_strikes(Symbol, Timestamp)`, `options(model::OptionsRequest)`.

- [ ] **Step 1: тесты** — не-Connector тесты соответствующих Go-файлов: `history_collects_parts`, `history_single_part_order`, `history_wakes_on_recovery`, `history_catalog_race`, `tick_accumulation_batch`, `tick_zero_time_fallback`, `tick_parse_negatives`, `subscribe_ticks_wrong_sec_id`, `subscribe_ticks_no_rq_ticks`, `subscribe_ticks_multi_security`, `subscribe_ticks_s_form`, `poll_ticks`, `securities_info_from_spec_cache`, `subscribe_does_not_request_spec_on_unsubscribe`, `spec_error_keeps_subscription`, `spec_refetched_on_reconnect`, `client_limits_unknown_client`, `portfolio_layouts_are_explicit_i`, `portfolio_no_data`, `cln_sec_permissions_stored_form_i`, `market_ord_event`, `margin_errors`, `margin_mct_behavior`, `market_ord_unknown_sec_id`, `market_ord_every_record`, `market_ord_during_load`, `max_buy_sell_formula_points`, `margin_snapshot_includes_rate`, `margin_rate_unknown_fails`, `relogin_resets_margin_rates`, `cross_unknown_rate_fails`, `cln_sec_permissions_from_margin_template`, `old_news_payload_matches_dll`, `news_errors`, `get_news_body_request`, `old_news_empty_store_payload`, `news_body_callback_s`. Go-тесты с `Connector`/`MatchDLL` через XML здесь не повторяются: их покрывает Task 18. Исполнитель составляет таблицу в Task 19.
- [ ] **Step 2:** `cargo test --all-features --test client_data` — FAIL.
- [ ] **Step 3: перенести код.**
- [ ] **Step 4:** PASS; `make rust-verify` — PASS.
- [ ] **Step 5: Commit** `feat(rust): Client history, ticks, positions, portfolios, margin, news, options`

### Task 18: Golden-сверка с Go

**Files:**
- Create: `native/rustgolden_test.go`, `rust/tests/golden.rs`, `rust/src/records/golden_tests.rs`, `rust/testdata/golden/*.json` и `rust/testdata/golden/records/*.json` (сгенерированы)
- Modify: `Makefile` (цель `rust-golden`, вызов check из `rust-verify`), `.github/workflows/rust-test.yml` (Go уже настроен)

**Interfaces:**
- Consumes: Go `native.Client`, `testserver`; Rust `Client`, `testserver`.
- Produces: формат golden-файла (один файл на сценарий, `rust/testdata/golden/<scenario>.json`):
  ```json
  {"scenario": "<name>",
   "startup": "records/testdata/startup-demo.hex",
   "snapshot": "records/testdata/main1-demo.hex.gz",
   "subscribe": [{"Board":"TQBR","SecCode":"SBER"}],
   "mains": ["records/testdata/order-new-inject.hex"],
   "batches": [[{"Trade": {...}}, ...], ...]}
  ```
  `batches` — пачки, которые получил обработчик `Run` после загрузки, по одной на каждый непустой опрос. Каждое событие сериализуется как `{"<GoTypeName>": <json.Marshal(value)>}`; имя типа — `reflect.TypeOf(ev).Elem().Name()` или `.Name()` для значений. Загрузочные события из `OnLoadEvent` пишутся в отдельный ключ `"load"` тем же форматом.
- **Сценарии:** для каждого `native/records/testdata/*-inject*.hex` сценарий `<имя без .hex>`: `mains = [этот файл]`, `subscribe` пуст. Плюс сценарии `misc-live` (`misc-live.hex.gz`), `e07-tail-live`, `secparam-live`, `quotation-live`, `quote-live` с теми же `startup`/`snapshot`. Список задаётся константой в Go-тесте.
- **Сравнение в Rust (`tests/golden.rs`):** для каждого JSON поднять `testserver` с теми же входами, `Client::dial` с `on_load_event`, `queue_main` по `mains`, `run`, пока не получено столько же пачек, сколько в golden (таймаут 10 с). Затем сериализовать через `serde_json::to_value` и сравнить после нормализации обеих сторон: ключи объектов приводятся к нижнему регистру без `_`; `null` ≡ `[]` ≡ `{}`; числа сравниваются как `i128` или, если дробные, как `f64` с точностью до последнего бита. Расхождение печатается как путь JSON и обе стороны.
- **Golden разбиения записей** (спецификация §5.4, п. 3, первая часть): для каждого `*.hex`/`*.hex.gz` из `native/records/testdata`, который начинается с RQ_MAIN-полезной нагрузки (`*-inject*.hex`, `*-live.hex(.gz)`, `main1-demo.hex.gz`), Go пишет `rust/testdata/golden/records/<имя>.json` = `{"records": [{"tag": 8, "body": "<hex>"}, ...], "error": {"tag": 127, "offset": 812} | null}` по `records.Records`. Rust-юнит-тест `records::golden_tests::records_split_matches_go` (внутри crate, потому что `records` закрыт) сравнивает с `records()`.
- **Остановка Go-прогона:** обработчик `Run` останавливается (возвращает sentinel-ошибку), когда testserver отдал все `mains` и после этого прошёл ещё один опрос. Для этого допускается добавить в `native/testserver` метод `PendingMain() int`. Это аддитивное изменение тестового пакета: публичный API `native.Client` не меняется.

- [ ] **Step 1:** написать `native/rustgolden_test.go` (`TestRustGolden`): без `RUSTGOLDEN` — `t.Skip`; `update` — перезаписывает файлы; `check` — сравнивает с файлами на диске и падает при отличии.
- [ ] **Step 2:** `RUSTGOLDEN=update go test -run TestRustGolden ./native` — создаёт файлы; `git diff --stat rust/testdata/golden` — файлы есть, ни один `batches` не пуст.
- [ ] **Step 3:** написать `rust/tests/golden.rs`; `cargo test --all-features --test golden` — найденные расхождения исправить в Rust-коде (Go — эталон). Если расхождение — баг Go, остановиться и сообщить пользователю, не менять Go без его согласия.
- [ ] **Step 4:** Makefile: `rust-golden` = `RUSTGOLDEN=update go test -run TestRustGolden ./native`; в `rust-verify` добавить первым шагом `RUSTGOLDEN=check go test -run TestRustGolden ./native`. `make rust-verify` и `make verify` — PASS.
- [ ] **Step 5: Commit** `test(rust): golden parity with the Go client`

### Task 19: Документация, релиз, живой smoke-тест

**Files:**
- Create: `.github/workflows/rust-release.yml`, `rust/tests/live.rs`
- Modify: `rust/README.md`, `rust/src/lib.rs` (crate docs + doctest), `README.md`, `AGENTS.md`, `docs/dll-update.md`, `.github/workflows/rust-test.yml`

**Interfaces:**
- Consumes: всё выше.

- [ ] **Step 1: `rust/tests/live.rs`**, тест `live_login_and_trades` с `#[ignore]`: читает `TC_LOGIN`, `TC_PASSWORD` и необязательный `TC_ADDRESS` (по умолчанию `tr1-demo5.finam.ru:3939`); `dial`, подписка на `TQBR:SBER`, `run` до первой пачки или 60 с, `logout`. Значения env никогда не печатаются.
- [ ] **Step 2: документация.**
  - `rust/README.md`: пример из спецификации §5.3; раздел «стабильность» (`testserver` нестабилен); таблица соответствия «Go-тестовый файл → Rust-тест / golden-сценарий / не переносится (Connector)» по всем `native/**/*_test.go`.
  - `lib.rs`: тот же пример как doctest `no_run`.
  - `README.md`, `AGENTS.md` §1 и §6: строки про `rust/` и `make rust-verify`.
  - `docs/dll-update.md`: шаг «после правки Go: `make rust-golden`, перенести изменение в `rust/`, `make rust-verify`».
- [ ] **Step 3: релиз.**
  - `rust-test.yml`: шаг `cargo semver-checks check-release` (`obi1kenobi/cargo-semver-checks-action@v2`, `package: txmlconnector-native`, `manifest-path: rust/Cargo.toml`) с `continue-on-error: true` до первого релиза и комментарием, что флаг снимается после `0.1.0`.
  - `rust-release.yml`: `on: push: tags: ["rust-v*"]`; проверка, что тег совпадает с `version` в `Cargo.toml`; `make rust-verify`; `cargo publish` в `rust/` с `CARGO_REGISTRY_TOKEN: ${{ secrets.CARGO_REGISTRY_TOKEN }}`.
  - Проверить имя: `cargo search txmlconnector-native --limit 1`. Если имя занято, заменить на `transaq-native` в `Cargo.toml`, README и workflow и сообщить пользователю.
- [ ] **Step 4:** `make rust-verify` и `make verify` — PASS; `cargo doc --no-deps --all-features` без предупреждений.
- [ ] **Step 5:** если есть `~/re/demo.env` и сейчас торговое время (09:50–23:50 МСК, будни): `set -a; . ~/re/demo.env; set +a; cd rust && cargo test --all-features --test live -- --ignored`. Результат записать в отчёт; если прогона не было — «не проверено на демо». Торговые операции живьём не выполняются.
- [ ] **Step 6: Commit** `docs(rust): README, runbook, release workflow and live smoke test`. Публикацию на crates.io и тег `rust-v0.1.0` делает пользователь.
