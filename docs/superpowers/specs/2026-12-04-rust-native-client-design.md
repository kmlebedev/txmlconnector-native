# Rust-порт нативного клиента TRANSAQ — дизайн

Дата: 2026-12-04. Ветка: `feat/rust-client`. Статус: на согласовании.

## 1. Зачем

Нужен клиент TRANSAQ на Rust с тем же поведением, что у Go-клиента `native.Client`: без вендорской DLL,
Wine и XML. Он живёт в этом же репозитории, чтобы обновление под новую DLL
([docs/dll-update.md](../../dll-update.md)) касалось обеих реализаций одновременно. Проверять обе
реализации нужно по одному и тому же эталону.

## 2. Цели, не-цели, анти-цели

**Цели**

- Перенести на Rust клиентский стек `native/` (около 11 тыс. строк Go без тестов): `cryptoprofile`,
  `wire`, `session`, `records`, `model`, `Client` (`client*.go`, `events*.go`, `recover.go`), а также ту часть `xmlcompat/security.go`, которую использует клиент: сборку
  `model.Security` из записи каталога.
- Перенести `native/testserver`, поддельный TRANSAQ-сервер. Без него клиент нельзя тестировать
  без сети.
- Перенести тесты: каждая группа Go-тестов получает Rust-аналог на тех же фикстурах.

**Не-цели**

- XML-коннектор `native.Connector` (`connector.go`) и XML-рендер (`xmlcompat/render.go`,
  `securityxml.go`), пакет `commands/`.
- `connector/` (Win32-адаптер DLL), `cmd/connector` (C ABI), `native/natsout`, `native/replay`,
  `native/internal/oracle`, RE-инструменты в `tools/`.
- C ABI и FFI-обёртки над Rust-клиентом.
- `native/trace.go` (`TraceKind`): это шаги жизненного цикла `Connector` для лога в формате `_dsp.log`,
  клиенту они не нужны.

**Анти-цели** (провал, даже если код компилируется)

- Rust-клиент молча расходится с Go и DLL: другой разбор записи, другой порядок событий, потеря
  событий при recover.
- Утекают секреты: логин, пароль, номера счетов попадают в код, фикстуры или логи.
- `RQ_TRANSACT` повторяется автоматически, или неизвестный исход транзакции выдаётся за ошибку
  либо за успех.
- Тесты ходят в сеть или требуют DLL/Wine.
- Деньги хранятся во `f64`.

## 3. Ограничения

Все правила [AGENTS.md](../../../AGENTS.md) §5 действуют и для Rust: секреты только через
`std::env::var`, деньги и объёмы — в собственном `Decimal` (units + scale, как `model.Decimal`), время
в UTC, `f64` только там, где на проводе `D`. Неизвестный исход транзакции —
`Error::OutcomeUnknown`. Живые прогоны идут только при заданных env-переменных
(`TC_LOGIN`/`TC_PASSWORD`), иначе тест помечен `#[ignore]` или пропускается. Торговые операции живьём
выполняются только по явному согласию.

- Rust **1.100.1** (решение пользователя 2026-12-04): toolchain закреплён в `rust/rust-toolchain.toml` (`channel = "1.100.1"`, компоненты `rustfmt`, `clippy`), `rust-version = "1.100.1"`, edition 2024. CI ставит ту же версию.
- Комментарии в коде на английском, документация на русском.

## 4. Варианты (выбор сделан)

| Вариант | Суть | Плюсы | Минусы |
|---|---|---|---|
| **А. Async на tokio, модули 1:1 с Go-пакетами** ✅ | Один crate, модули повторяют `native/*`; `Client::dial(cfg).await`, отмена через drop и `tokio::time::timeout` вместо `context.Context` | Изменения при обновлении DLL переносятся по одному runbook; привычный стиль для сетевых Rust-сервисов | Клиент привязан к tokio |
| Б. Блокирующий клиент на `std::net` и потоках | Почти без зависимостей | Проще код | Таймауты, отмена и таймер TTL сессии при recover/relogin сложнее; из async-кода пришлось бы звать через `spawn_blocking` |
| В. Протокол без ввода-вывода (sans-IO) + адаптер tokio | Чистое ядро, тонкий транспорт | Лучше тестируется, не зависит от рантайма | `session` в Go перемешан с вводом-выводом; структура разойдётся с Go, и обновлять под DLL станет тяжелее |

Пользователь выбрал **А**.

## 5. Решения

### 5.1 Размещение

```
rust/
  Cargo.toml            # crate txmlconnector-native (lib), пока без workspace
  src/
    lib.rs              # pub mod ...; re-export Client, ClientConfig, Error
    crypto/             # ← native/cryptoprofile (GOST 28147-89, gamma/CFB, vendor S-boxes)
    wire/               # ← native/wire (frame header, CRC, codec)
    session/            # ← native/session (login, transact, recover, requests…)
    records/            # ← native/records (decode, Catalog, TradeDedup, cp1251)
    model/              # ← native/model (Decimal, Symbol, Event и все типы)
    client/             # ← native/client*.go, events*.go, recover.go, trace.go
    testserver.rs       # ← native/testserver; pub за feature "testserver"
  tests/                # интеграционные тесты клиента через testserver
```

Модули и файлы называются так же, как Go-пакеты и Go-файлы (`client_orders.go` → `client/orders.rs`).
Комментарии-ссылки на DLL (`FUN_…`, RE-задачи, статусы S/O/D/I) переносятся вместе с кодом: по ним
сверяются обе реализации.

### 5.2 Зависимости

- runtime: `tokio` (`net`, `time`, `sync`, `rt`, `io-util`; `macros` — только с feature
  `testserver`), `sha1` (ключ в cryptoprofile), `thiserror`, `encoding_rs` (cp1251 вместо
  `golang.org/x/text`); опционально `serde` (feature `serde`).
- `flate2` и `quick-xml` из первой редакции спецификации в runtime **не входят**: по решениям
  ревью zlib (тела новостей, RQ_INQUIRE_UT) и разбор шаблонов маржи портированы как свои модули с
  семантикой Go `compress/zlib` и `encoding/xml` (`src/zlib.rs`, `src/records/margintemplate.rs`).
- dev: `tokio` (`macros`, `rt-multi-thread`, `test-util`), `flate2` (фикстуры `*.gz` и сжатие в
  тестах), `hex`, `serde_json`.
- Прочие зависимости — только с отдельного согласия, как для Go `native/`.

### 5.3 API (форма, не окончательная сигнатура)

```rust
let client = Client::dial(ClientConfig {
    address: "tr1-demo5.finam.ru:3939".into(),
    login: std::env::var("TC_LOGIN")?,
    password: std::env::var("TC_PASSWORD")?,
    ..Default::default()
}).await?;
client.subscribe(Subscription { all_trades: vec![sber.clone()], quotations: vec![sber], ..Default::default() }).await?;
client.run(RunOptions { rq_delay: Duration::from_millis(100), ..Default::default() }, |events| {
    for ev in events { match ev { Event::Trade(t) => ..., Event::ServerStatus(s) => ..., _ => {} } }
    Ok(())
}).await?;
```

- `model::Event` — закрытый `enum` (`#[non_exhaustive]`), его варианты повторяют реализации Go-интерфейса
  `model.Event`.
- Каждый публичный метод `Client` из Go получает async-аналог в `snake_case`, включая
  `StartHistory`/`SymbolByBoard` и колбэки `ClientConfig`: Go-клиент используется не только
  коннектором, но и gRPC-сервером в txmlconnector, так что это часть клиентского API. `StartHistory`
  становится `tokio::spawn` + `JoinHandle`/oneshot вместо `onDone` и `context.WithoutCancel`.
- **Владение соединением и отмена.** Соединением `session::Conn` владеет одна задача-актор
  (`tokio::spawn`). Методы клиента отправляют ей запрос через `mpsc` и ждут ответ в `oneshot`.
  Начатый обмен актор всегда доводит до конца, поэтому drop future у вызывающего никогда не
  рассинхронизирует поток кадров. Семантика Go при этом сохраняется:
  - drop до записи кадра: запрос снимается, на провод ничего не уходит;
  - drop или таймаут после записи: актор помечает ответ как «брошенный» (аналог `abandoned` в
    `session/login.go`), потом пропускает его и продолжает работу. Для транзакций
    (`RQ_TRANSACT`) вызывающий, если он ещё ждёт, при таймауте получает
    `Error::OutcomeUnknown { transaction_id }`. Если future уничтожен, исход заявки видно по событиям
    `Order`/`StopOrder` из `RQ_MAIN`. Автоповтора нет;
  - таймаут запроса (`RequestTimeout`) действует внутри актора, как в Go; внешний
    `tokio::time::timeout` на методе равносилен drop.
  `abandoned_test.go` и `recover_race_test.go` переносятся на эту модель.
- Колбэки `ClientConfig` (`OnLogin`, `OnDictionaries`, `OnSecurities`, `OnLoadEvent`) становятся
  `Option<Box<dyn Fn(..) + Send + Sync>>`. Хук `Dial` становится трейтом или замыканием, которое
  возвращает `AsyncRead + AsyncWrite`; через него `testserver` подключается без TCP.
- Ошибки: `enum Error` в каждом модуле (`wire::Error`, `session::Error` …) и общий
  `txmlconnector_native::Error`. Варианты соответствуют Go-sentinel-ошибкам (`ErrHeaderCRC`,
  `ErrRecoveryTimeout`, `ErrOutcomeUnknown`, `LoginError{code,text}` …).
- Внутреннее состояние клиента (Go: `mu sync.Mutex` + карты) переходит в `std::sync::Mutex` над
  структурой состояния. Блокировка не держится через `.await`.

### 5.4 Тесты

Три уровня, все офлайн:

1. **Юнит-тесты модулей** (`#[cfg(test)]`), перенесённые из Go-тестов того же пакета: crypto
   (известные векторы из `gost_test.go`), wire (hex-кадры), session, records, model (`Decimal`).
2. **Клиент через testserver** (`rust/tests/`): аналоги `native/client*_test.go`, `recover_test.go`,
   `securities_test.go`.
3. **Сверка с Go по golden-файлам** (решение проектировщика, см. §6). Генератор — Go-тест
   `native/rustgolden_test.go`, который включается флагом `RUSTGOLDEN=update|check`
   (без флага он `t.Skip`). Это тест, а не отдельная программа, потому что так ему доступны
   `testserver.New(t)` и внутренности пакета, и публичный Go-API не меняется. Генератор делает две
   вещи:
   - прогоняет `records`-декодер по фикстурам `native/*/testdata` и пишет записи;
   - через `testserver` проигрывает сценарии «логин → загрузка → опросы RQ_MAIN с фикстурами»
     и пишет **события клиента** в порядке доставки, с границами пачек `Run`.
   Результат — JSON в `rust/testdata/golden/*.json`. Rust-тест проигрывает те же сценарии и сравнивает. Rust-тест
   декодирует те же фикстуры и сравнивает с этим JSON. Цепочка проверки: Go сверен с DLL (RE-3, `*-dll.xml`),
   Rust сверен с Go. Так эталон DLL доходит до Rust без порта XML-рендера.
   - Go-тесты, которые сравнивают с DLL через `xmlcompat`/`oracle`, в Rust покрываются golden-сверкой,
     а не прямым переносом.

Фикстуры не копируются: Rust-тесты читают `../native/*/testdata` по пути от `CARGO_MANIFEST_DIR`.

### 5.5 Сборка и CI

- `Makefile`: цель `rust-verify`, которая запускает `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
  и `cargo test` в `rust/`, плюс проверку, что golden-файлы актуальны (`RUSTGOLDEN=check go test -run TestRustGolden ./native`).
  `make verify` (Go) не меняется.
- CI: workflow `rust-test.yml` (ubuntu и macOS), запускается при изменениях в `rust/**`, `native/**`,
  `native/rustgolden_test.go`.
- `AGENTS.md`, `README.md`, `docs/dll-update.md`: короткие разделы про Rust-порт. Новый шаг runbook:
  после правки Go перегенерировать golden-файлы и перенести изменение в `rust/`.

### 5.6 Публикация на crates.io

Решение пользователя: crate публикуется на crates.io. Дальше в этом разделе — решения проектировщика:

- **Имя:** `txmlconnector-native`, если оно свободно (проверить перед первым релизом), иначе
  `transaq-native`. Лицензия `MIT` (как `LICENSE` репозитория, копия в `rust/LICENSE`).
  В `Cargo.toml` указываются `repository`, `description`, `keywords`, `categories`, `readme`
  (`rust/README.md`).
- **Версии:** semver независимо от Go-модуля (в Go тегов пока нет), начиная с `0.1.0`. Пока версия 0.x,
  ломающие изменения поднимают minor. Тег релиза — `rust-v<версия>`.
- **Публичный API:** доступны только `Client`, `ClientConfig`, `RunOptions`, `Subscription`, `Error`,
  модуль `model` и нужные клиенту типы `session` (`Info`, `ClientInfo`). Модули `crypto`, `wire`,
  `records` и внутренности `session` закрыты (`pub(crate)`), чтобы протокол можно было менять под
  новые DLL без major-версий. Публичные enum и структуры получают `#[non_exhaustive]`.
- **Feature `testserver`:** публикуется (пригодится пользователям crate в их тестах), но в документации
  помечается как нестабильный и не подпадающий под semver.
- **Состав пакета:** через `include` в пакет попадают только `src/**`, `README.md`, `LICENSE`,
  `Cargo.toml`. Тесты на фикстурах из `../native` в пакет не входят и идут только в репозитории.
- **CI:** `cargo publish --dry-run` и `cargo semver-checks` (относительно последней опубликованной
  версии, со второго релиза) в `rust-test.yml`. Workflow `rust-release.yml` запускается по тегу
  `rust-v*` и выполняет `cargo publish` с секретом `CARGO_REGISTRY_TOKEN`. Секрет заводит владелец
  репозитория. Первую публикацию выполняет человек: это внешнее действие, агент его без согласия
  не делает.
- **rustdoc:** у каждого публичного элемента есть doc-комментарий (`#![warn(missing_docs)]`), пример из
  §5.3 оформлен как doctest с `no_run`.

### 5.7 Порядок работ

Снизу вверх, каждый шаг с тестами: `model` (Decimal, Symbol) → `crypto` → `wire` → `records` (+ Catalog,
cp1251) → `testserver` → `session` → `client` (load, poll/run, subscribe, recover) → остальные методы
клиента группами (история и тики, заявки и стопы, позиции, лимиты и портфели, новости, опционы,
РПС/РЕПО, сервис) → golden-сверка → Makefile, CI, документация → подготовка публикации (`cargo publish --dry-run`).

## 6. Оставлено исполнителю

- Точные сигнатуры и имена Rust-типов: идиоматичный перевод Go-API с сохранением смысла.
- Как устроен `run`: замыкание-обработчик, как в Go, или дополнительно `Stream` событий.
- Как `testserver` подменяет транспорт: in-memory duplex (`tokio::io::duplex`) или loopback TCP.
- Формат golden JSON и набор фикстур, по которым он строится (минимум все `*.hex`/`*.hex.gz` из
  `native/records/testdata`).
- *Решения проектировщика, не пользователя:* golden-сверка с Go через Go-тест, включая события
  (§5.4, п. 3); актор-владелец соединения и семантика отмены (§5.3); перенос всех публичных методов
  `Client` без `trace.go`; feature `testserver`; размещение в `rust/` без Cargo workspace;
  `encoding_rs` для cp1251; всё в §5.6, кроме самого факта публикации.

## 7. Как проверяем готовность

- `make rust-verify` зелёный (включая `cargo publish --dry-run`); `make verify` (Go) по-прежнему зелёный.
- У каждого Go-тестового файла клиента есть Rust-аналог, или в golden-сверке явно отмечено, чем он
  покрыт; таблица соответствия лежит в `rust/README.md`.
- Живой прогон на демо-сервере (логин, загрузка, подписка на сделки) под env-переменными. Если он не
  выполнялся, в отчёте так и написано: «не проверено на демо».
