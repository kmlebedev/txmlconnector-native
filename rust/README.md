# txmlconnector-native (Rust)

Чистый Rust-клиент TRANSAQ (Finam), совместимый по протоколу с `txmlconnector64.dll`: тот же
провод, те же события и ошибки, что у Go-клиента `native.Client` этого репозитория. Без CGO, без
DLL, без Wine. Нужен рантайм tokio. MSRV и тулчейн — `1.100.1` (`rust-toolchain.toml`).

## Пример

```rust,no_run
use std::time::Duration;

use txmlconnector_native::model::{Event, Symbol};
use txmlconnector_native::{Client, ClientConfig, RunOptions, Subscription};

async fn demo() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = ClientConfig::new(
        "tr1-demo5.finam.ru:3939",
        std::env::var("TC_LOGIN")?,
        std::env::var("TC_PASSWORD")?,
    );
    let client = Client::dial(cfg).await?;

    let sber = Symbol::new("TQBR", "SBER");
    let mut sub = Subscription::new();
    sub.all_trades = vec![sber.clone()];
    sub.quotations = vec![sber];
    client.subscribe(&sub).await?;

    client
        .run(RunOptions::with_rq_delay(Duration::from_millis(100)), |events| {
            for ev in events {
                match ev {
                    Event::Trade(t) => {
                        println!("trade {}:{} {} x {}", t.board, t.sec_code, t.price, t.quantity)
                    }
                    Event::ServerStatus(s) => println!("server status: {s:?}"),
                    _ => {}
                }
            }
            Ok(())
        })
        .await?;
    Ok(())
}
```

Этот пример компилируется как doctest (`no_run`): `src/lib.rs` подключает README через
`#[cfg(doctest)]`. Живой прогон — `tests/live.rs` (см. ниже).

### Как заполнять структуры

Публичные структуры конфигурации и команд помечены `#[non_exhaustive]`: вне крейта их нельзя
собрать литералом `Struct { .. }`, чтобы новые поля не ломали semver. Берите конструктор
(`ClientConfig::new`, `Subscription::new`, `HistoryRequest::new`, `TickRequest::new`,
`RunOptions::with_rq_delay`) или `Default::default()` и присваивайте поля:

```rust
use std::time::Duration;
use txmlconnector_native::ClientConfig;
use txmlconnector_native::model::{Decimal, NewOrder, Symbol};

let mut cfg = ClientConfig::new("host:3939", "login", "password");
cfg.request_timeout = Duration::from_secs(10);

let mut order = NewOrder::default();
order.client = "CLIENT".into();
order.symbol = Symbol::new("TQBR", "SBER");
order.buy_sell = b'B';
order.price = Decimal::new(25_000, 2);
order.quantity = 1;
```

### Отмена торгового future

Методы `RQ_TRANSACT` возвращают `PendingTransaction`, поэтому обычный `client.new_order(req).await`
работает как прежде. Если future может быть отменён, сохраните локальный ID до `.await`. После
`drop` актор не повторяет команду, а непрочитанный исход сохраняет в клиенте:

```rust,no_run
use std::time::Duration;
use txmlconnector_native::Client;
use txmlconnector_native::model::NewOrder;

async fn place(client: &Client, order: NewOrder) {
    let pending = client.new_order(order);
    let local_id = pending.local_id();

    if tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .is_err()
    {
        // None означает, что обмен ещё идёт, команда не была записана или исход уже забран.
        // После завершения обмена результат можно забрать ровно один раз.
        let outcome = client.take_transaction_outcome(local_id);
        if let Some(result) = outcome {
            // Не повторять RQ_TRANSACT автоматически ни при Ok, ни при Err.
            let _ = result;
        }
    }
}
```

До записи брошенная команда отбрасывается без сохранённого исхода. После записи сохраняется
любой завершённый исход: успех, известный отказ сервера или `Error::OutcomeUnknown`. Опрос
`take_transaction_outcome` следует выполнять только после отмены future, позже по событию или
таймеру приложения, а не в тесном цикле; `None` сам по себе не означает неудачу. Не забирайте
исход у живого `PendingTransaction`: этим вы передадите результат watcher'у вместо ожидающего
вызова. Каждый исход отменённой операции нужно в конечном счёте забрать: непрочитанные записи
хранятся до удаления `Client`. При обычном `.await` результат извлекается автоматически.

### Классификация ошибок в своём цикле `poll`

`run` сам решает, восстанавливать ли связь. Если вы опрашиваете `poll` сами:
`err.is_connection_lost()` — связь потеряна, нужен `reconnect`; `Error::NotConnected` — неудачный
`reconnect` отсоединил сессию, нужен новый `reconnect`; `Error::ClientClosed` — клиент закрыт;
`Error::Recovering` — идёт `reconnect`, повторите после него; остальное (`err.root()` снимает
Go-префиксы `op: `) — ошибка протокола или запроса, переподключение не поможет.

## Что есть

- `Client`: `dial`, `subscribe`/`unsubscribe`, `poll`/`poll_partial`/`run`, история и тики
  (`history`, `start_history`), заявки, стоп- и условные заявки, РПС/РЕПО, смена пароля, позиции,
  лимиты, портфели, маржа, новости, опционы, `logout`/`close`/`reconnect`. Сетевые операции
  асинхронны: большинство методов — `async fn` в `snake_case`, торговые методы синхронно
  возвращают реализующий `Future` `PendingTransaction`. Геттеры состояния (`info`, `stats`,
  `securities`, `accounts` и т. п.) синхронные. Не портированы методы, раскрывающие внутренности Go
  (`Conn()`, `Catalog()` как сырой каталог).
- Всегда возвращают `Error::Unsupported` и ничего не отправляют (раскладка запроса не
  восстановлена, I): `portfolio_tplus`, `portfolio_mct`, `mc_portfolio`, `united_portfolio`,
  `united_equity`, `united_go`, `new_mrepo_order`, `new_report`; у `new_order`, `new_stop_order` и
  `new_cond_order` — флаги без восстановленной раскладки (см. документацию методов).
- `model::Event` — закрытый `#[non_exhaustive]` enum, его варианты повторяют реализации Go-интерфейса
  `model.Event`.
- Деньги и объёмы — `model::Decimal`; время — UTC.
- Feature `serde` — сериализация моделей (только `Serialize`). Формат — serde по умолчанию и
  **не совпадает с Go-JSON**: ключи в `snake_case` (`sec_code`, а не `SecCode`), варианты
  `model::Event` — во внешнем теге (`{"Trade": {...}}`). Golden-сверка с Go нормализует ключи
  (нижний регистр, без `_`) и сравнивает имена типов без учёта регистра.

## Стабильность

- Публичный API крейта следует semver (`cargo semver-checks` в CI; до `0.1.0` шаг не блокирует).
- Feature `testserver` (`testserver::Server`, порт `native/testserver`) **нестабилен**: не входит в
  semver-контракт и может меняться в любом релизе. Нужен только тестам крейта и потребителей,
  которые хотят прогнать клиент офлайн.
- Модули `crypto`, `records`, `session`, `wire`, `zlib` — внутренние (`pub(crate)`).

## Отличия от Go и известные ограничения

- **Часовой пояс.** `server_time_difference` берёт пояс хоста так же, как Go (`time.Local`):
  `$TZ`, затем `/etc/localtime` (TZif v1/v2/v3). На Windows — UTC.
  `ClientConfig::local_utc_offset_secs` переопределяет смещение.
- **`history()` без внутреннего таймаута.** Ему нужен работающий `run` или `poll`. Вызывающий
  оборачивает его в `tokio::time::timeout` либо берёт `start_history` и вызывает `abort` у
  `JoinHandle`; оба способа безопасны и никогда не отменяют начатый обмен (актор доводит его до
  конца). Как и в Go, хвост брошенного запроса может завершить следующий запрос по той же серии.
- **`run` и `poll_partial`.** `run` вызывает обработчик на каждый ответ RQ_MAIN, включая пустые.
  `poll_partial` возвращает события, декодированные до ошибки (`Polled.events` + `Polled.error`).
- **Транзакции.** `RQ_TRANSACT` никогда не повторяется автоматически; неизвестный исход —
  `Error::OutcomeUnknown { local_id }`, итог заявки смотрите по событиям `Order`/`StopOrder`.
  Сохранение исхода после отмены future описано выше в «Отмена торгового future». `local_id`
  (`LocalTransactionId`) — локальный номер процесса: он не уходит на сервер и не является номером
  транзакции сервера, поэтому его нельзя передать в `cancel_*`. Номера сервера везде имеют тип
  `TransactionId` (`Order`, `StopOrder`, `RpsTradeForExecution`, `ExecutionReport`,
  `make_ord_own`).
- **Неудачный `reconnect`.** Если не удались соединение или вход (`dial: …`, `login: …`), старое
  соединение остаётся на месте. Если не удались загрузка или переподписка (`load: …`,
  `resubscribe: …`), новое соединение отсоединяется: запросы и `run` дают `Error::NotConnected`,
  пока следующий `reconnect` не завершится успехом.
- **Цены заявок.** Цена с избыточной точностью усекается к нулю, как в Go.
- **Отличия от Go в поведении (по итогам финального ревью):**
  - `close`/`logout` во время `run`: `run` сразу возвращает `Error::ClientClosed` — без
    восстановления, без событий `ServerStatus` и без новых соединений (Go принимал закрытый сокет
    за потерю связи). После `close`/`logout` `reconnect` отклоняется с `Error::ClientClosed`, не
    открывая соединение (актор сессии остановлен навсегда).
  - Короткое восстановление останавливается сразу (как при фатальном отказе), если клиент закрыт
    или неудачный `reconnect` отсоединил соединение (`Error::NotConnected` в `last` у
    `RecoveryTimeout`), а не повторяет попытки до конца окна.
  - `reconnect` выполняется в отдельной задаче: брошенный (dropped) вызов не прерывает его,
    клиент не остаётся в состоянии «идёт восстановление».
  - `subscribe`/`history` во время `reconnect` возвращают `Error::Recovering` (текст Go:
    `transaq: connection is being recovered`).
  - Заявки (`new_order`, `new_stop_order`, `new_cond_order`, `new_rps_order`,
    `new_repo_order`): цена в единицах шага и количество, не помещающиеся в 32-битное поле, и
    количество ≤ 0 отклоняются `Error::InvalidArgument` до отправки (Go молча усекал `int32()`, а
    умножение при пересчёте переполнялось). Если число знаков цены для инструмента неизвестно,
    допускается только цена с `scale == 0`. Для корректных входов полезная нагрузка байт в байт
    как у Go.
  - RQ_INQUIRE_UT: объявленные размеры шаблона больше 64 МиБ или отрицательные отклоняются, а
    распаковка останавливается на байт позже объявленного размера; в ошибке несовпадения размера
    тогда стоит усечённая длина (`inflated N+1 bytes, header says N`), а не полная.
  - `Info` (ответ RQ_PWD): неопознанные поля скрыты, у опознанных — методы-аксессоры.
  - `ClientConfig` в `Debug` не показывает ни пароль, ни логин.
- **XML-коннектор не портирован.** `native.Connector`, `xmlcompat`, C ABI (`cmd/connector`),
  `natsout` и `replay` остаются только в Go.
- **Строки CP1251.** Rust декодирует текстовые поля протокола из CP1251 в UTF-8 на границе
  `records`, поэтому публичная модель содержит обычные `String`. Часть строковых полей Go хранит
  исходные CP1251-байты в `string` и декодирует их позже в `xmlcompat`; это намеренное отличие
  моделей, а не потеря данных. Golden-сверка нормализует такие Go-строки в UTF-8 перед сравнением.
  Разбор русского текста проверяют тесты `parse_client_new_cp1251` и
  `order_new_cp1251_broker_ref`.
- **Golden-сверка с Go.** Эталон — Go-клиент: `make rust-golden` перезаписывает
  `rust/testdata/golden` Go-тестом `TestRustGolden`, `make rust-verify` сначала сверяет их
  (`RUSTGOLDEN=check`), затем fmt, clippy, тесты и `cargo publish --dry-run`.

## Проверка

```bash
make rust-verify          # из корня репозитория; тулчейн 1.100.1 берётся через rustup
cd rust && cargo doc --no-deps --all-features
```

Живой smoke-тест на демо-сервере (будни 09:50–23:50 МСК; торговых операций не шлёт — только
вход, подписка на `TQBR:SBER`, `run` до первой пачки или 60 с, `logout`):

```bash
set -a; . ~/re/demo.env; set +a        # TC_LOGIN, TC_PASSWORD, опционально TC_ADDRESS
cd rust && cargo test --all-features --test live -- --ignored
```

Значения переменных окружения не печатаются.

### Сверка разбора маржинального шаблона с Go

`tools/margintemplate_go_compare.rs` — две ручные сверки `parse_margin_template` с Go
`records.ParseMarginTemplate` на внешнем корпусе документов. Файл не входит в опубликованный
пакет и компилируется только с `--cfg txc_go_compare`; входные файлы готовятся вне репозитория
(корпус и вывод небольшой Go-программы по тем же документам), поэтому в обычный прогон и CI эти
тесты не входят:

```bash
cd rust
# XO_DOCS: документ на строку (\n — перевод строки); XO_GO: на строку `ERR <err>` или
# `OK id=%d name=%q n=<instruments>` из Go.
RUSTFLAGS='--cfg txc_go_compare' XO_DOCS=docs.txt XO_GO=go.txt \
    cargo test --all-features --lib go_compare::margin_fuzz_compare -- --ignored --nocapture
# R3_IN: hex-документ на строку; R3_OUT: полный дамп разбора для сравнения с Go.
RUSTFLAGS='--cfg txc_go_compare' R3_IN=in.hex R3_OUT=out.txt \
    cargo test --all-features --lib go_compare::margin_fuzz_dump -- --ignored
```

Детерминированный мутационный фаззинг без внешних входов (`decode_reply`, zlib, разбор
маржинального шаблона) входит в обычный прогон: `src/client/fuzz_tests.rs`.

## Соответствие Go-тестов Rust-тестам

Rust-тесты офлайн: модульные (`#[cfg(test)]` в `src/`), клиентские через `testserver`
(`tests/*.rs`) и golden-сверка с Go (`tests/golden.rs`, `records::golden_tests`; сценарии — по
`records/testdata/*-inject*.hex`).

| Go-тестовый файл | Rust-тест / golden-сценарий |
|---|---|
| `native/client_test.go`, `client_trades_test.go`, `client_subscribe_test.go`, `client_securities_test.go` | `tests/client_run.rs` |
| `native/recover_test.go` | `tests/recover.rs` |
| `native/client_snapshot_test.go` | `tests/client_snapshot.rs` |
| `native/client_history_test.go`, `client_history_limit_test.go`, `client_ticks_*_test.go` (3 файла), `client_secinfo_test.go`, `client_limits_test.go`, `client_news_test.go`, `client_news_body_test.go`, `client_portfolio_test.go`, `client_margin_test.go` | `tests/client_data.rs` (+ `src/client/{ticks,margin}.rs`) |
| `native/client_orders_test.go`, `client_moveorder_test.go`, `client_stoporders_test.go`, `client_rps_test.go`, `client_password_test.go` | `tests/client_orders.rs` (+ `src/session/changepwd.rs`) |
| `native/client_service_test.go` | `tests/client_service.rs` (+ `src/client/{mod,service}.rs`) |
| `native/client_options_test.go` | `tests/client_data.rs` (`options_version_gate`, `option_requests_payloads`) + `src/session/options.rs`; XML-формы — не переносятся (Connector/XML) |
| `native/client_message_test.go` | golden-сценарий `message-inject` / `server-msg-0f-inject` (`tests/golden.rs`); XML-рендер — не переносится (Connector/XML) |
| `native/client_positions_test.go` | golden-сценарии `position-sec-inject`, `position-forts-inject` + `tests/client_data.rs::forts_positions_from_holdings_reply` |
| `native/securities_test.go` | `tests/client_run.rs`, `tests/client_service.rs::dial_loads_demo_catalog`; XML-вывод — не переносится (Connector/XML) |
| `native/rustgolden_test.go` | сам генератор golden (`make rust-golden`); потребитель — `tests/golden.rs` |
| `native/connector_*_test.go` (errortexts, matrix, orders_load, smoke, test, trace) | не переносится (Connector/XML) |
| `native/xmlcompat/*_test.go` (alltrade, render, security, securityxml, startup) | не переносится (Connector/XML); разбор `securityxml` частично — `src/records/catalog.rs` |
| `native/natsout/natsout_test.go`, `native/replay/replay_test.go` | не переносится (NATS-выход, реплей Go-инструментария) |
| `native/cryptoprofile/gost_test.go` | `src/crypto/tests.rs` |
| `native/model/decimal_test.go` | `src/model/decimal.rs` |
| `native/wire/wire_test.go` | `src/wire/tests.rs`, `src/wire/frame.rs` |
| `native/records/{alltrade,candles,catalog,client,clienttrade,limits,margin,margintemplate,message,misc,news,options,order,portfolio,quotation,quote,records,rps,secinfo,secparam,security,startup,stoporder,ticks}_test.go` | одноимённые модули `src/records/*.rs` (`#[cfg(test)]`); `records_test.go` — `src/records/mod.rs`; события — golden-сценарии `rust/testdata/golden/*.json` |
| `native/records/oracle_test.go` | не переносится (оракул DLL, нужен Wine); результаты оракула уже в фикстурах `native/records/testdata`, которые читают Rust-тесты |
| `native/session/login_test.go`, `abandoned_test.go` | `src/session/login/tests.rs` |
| `native/session/{changepwd,errortable,history,inquireut,options,portfolio,recover,requests,secspec,ticks,transact}_test.go` | одноимённые модули `src/session/*.rs` |
| `native/session/recover_race_test.go` | `src/session/recover.rs::restore_close_race` (гонку `Close`/`Restore` в Rust исключает актор; проверяется последовательное свойство) |
