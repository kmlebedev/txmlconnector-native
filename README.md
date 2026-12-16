# txmlconnector-native

Чистый Go-клиент торгового сервера TRANSAQ (Finam), восстановленный по вендорской
`txmlconnector64-6.47.2.26.4.dll`, и всё, что нужно, чтобы держать его совместимым с новыми
версиями DLL: документация протокола, RE-инструменты, фикстуры, оракул и скиллы агентов.

- **`native.Client`** — типизированный клиент без DLL, Wine и XML: логин, каталог, подписки,
  история/тики, заявки и стопы, позиции/лимиты/портфели, новости, опционы, РПС/РЕПО.
- **`native.Connector`** — XML-коннектор поверх `native.Client`: 45/45 команд TXmlConnector,
  XML колбэков побайтно как у DLL (`connector.Connector`).
- **`cmd/connector`** — C ABI drop-in: `libtxmlconnector.so` / `.dylib` / `txmlconnector64.dll`
  с 9 экспортами оригинальной DLL.
- **`tools/`, `docs/protocol/`** — восстановленный протокол (статусы S/O/D/I), процедуры RE-1…RE-4,
  runbook обновления DLL.

Репозиторий выделен из [kmlebedev/txmlconnector](https://github.com/kmlebedev/txmlconnector)
2026-11-10 с сохранением истории (см. [docs/migration.md](docs/migration.md)). gRPC-сервер,
gRPC-клиент, AI-терминал и Docker-образы остались там и импортируют этот модуль.

## Установка

```bash
go get github.com/kmlebedev/txmlconnector-native@latest
```

## Нативный клиент

```go
import (
    "github.com/kmlebedev/txmlconnector-native/native"
    "github.com/kmlebedev/txmlconnector-native/native/model"
)

ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
defer cancel()

client, err := native.Dial(ctx, native.ClientConfig{
    Address:  "tr1-demo5.finam.ru:3939",
    Login:    os.Getenv("TC_LOGIN"),
    Password: os.Getenv("TC_PASSWORD"),
})
if err != nil {
    log.Fatal(err)
}
defer client.Close()

sber := model.Symbol{Board: "TQBR", SecCode: "SBER"}
if err := client.Subscribe(ctx, native.Subscription{
    AllTrades:  []model.Symbol{sber},
    Quotations: []model.Symbol{sber},
}); err != nil {
    log.Fatal(err)
}
err = client.Run(ctx, native.RunOptions{RqDelay: 100 * time.Millisecond}, func(events []model.Event) error {
    for _, ev := range events {
        switch e := ev.(type) {
        case *model.Trade:
            log.Printf("trade %s:%s %s x %d", e.Board, e.SecCode, e.Price, e.Quantity)
        case *model.Quotation:
            log.Printf("quotation %s:%s %+v", e.Symbol.Board, e.Symbol.SecCode, e.Fields)
        case model.ServerStatus:
            log.Printf("server connected=%v recover=%v", e.Connected, e.Recover)
        }
    }
    return nil
})
```

XML-клиенты, написанные под DLL, используют `native.Connector` (тот же `connector.Connector`, что и
Win32-адаптер `connector.New`), а XML-структуры команд и колбэков — пакет `commands`.

## Rust-клиент

Тот же нативный клиент на Rust — крейт [`rust/`](rust/README.md) (`txmlconnector-native`, без CGO и
DLL): пример, отличия от Go и таблица соответствия тестов в [rust/README.md](rust/README.md).
Эталон — Go-клиент; проверка — `make rust-verify` (golden-сверка с Go, fmt, clippy, тесты,
`cargo publish --dry-run`). Релиз — тег `rust-v*` ([workflow](.github/workflows/rust-release.yml)).

## Состав

| Путь | Что |
|---|---|
| `native/` | `Client`, `Connector`, `wire`, `session`, `records`, `model`, `xmlcompat`, `cryptoprofile`, `replay`, `natsout`, `testserver` |
| `commands/` | XML-структуры команд и колбэков TXmlConnector |
| `connector/` | интерфейс `connector.Connector` и Win32-адаптер вендорской DLL (`windows/amd64`) |
| `cmd/connector/` | C ABI drop-in библиотека (cgo), header `include/txmlconnector.h` |
| `proto/marketdata/` | protobuf ленты сделок для `native/natsout` |
| `tools/re/` | RE-1…RE-4: Ghidra-скрипты, Python-модель протокола, прокси/оракул, `run_dll.sh`, `check_env.sh` |
| `tools/{tcproxy,replay-server,wire-decode,reference-harness}` | захват, проигрывание, декодирование, сравнение DLL ↔ native |
| `tools/{native-login,native-soak,native-trades}` | живые проверки (env-gated, read-only) |
| `tools/cabi/` | Zig-сборка C ABI и нормализатор PE (`pe-repro`) |
| `docs/protocol/` | восстановленный протокол, статусы S/O/D/I, `coverage.md` |
| `docs/dll-update.md` | **runbook обновления под новую DLL** |
| `docs/COMPATIBILITY.md`, `docs/ROADMAP-GO.md`, `docs/TRANSAQ-SERVER-RESEARCH.md`, `docs/research/` | совместимость, дорожная карта, исследование бинаря |
| `docs/deepseek/`, `docs/superpowers/plans/` | рабочие материалы команды агентов и план реализации (исторические) |
| `.claude/skills/`, `.kimi-code/skills/` | скиллы агентов: `dll-update`, `reverse-engineering`, `go-engineer` |
| `txmlconnector64-6.47.2.26.4.dll` | эталонная вендорская DLL (SHA-256 `a197e262…9726342`), не модифицируется |

## Облигационные R_QUOTES и AmBOOK: API и границы (2026-12-15)

- **Release note публичного API:** `records.AmBookLevel` сохранил имена полей, но смысл изменился (`Byte` — индекс строки source-книги; `flags`: `0x01` сторона, `flags & 0x03 == 2` clear, `0x04/0x08/0x10/0x20` — price/quantity/source/yield). `records.QuoteLevel` получил `Yield *int`, а `Deleted` теперь означает wire qty `-1`, а не `price < 1`. Это требует bump версии модуля и уведомления потребителя `txmlconnector` (AGENTS.md §1).
- **Поток событий `Client.Poll` изменился:** AmBOOK (0x5c) теперь даёт события `*model.Quotes` с непустым `Quote.Source`; живой read-only прогон на проде (2026-12-15) видел 0x5c только после подписки и только по подписанному secid (в первичной загрузке/idle — ничего), обновление source-строки приходит парой «удаление `-1` + новый уровень», clear-only запись даёт событие с пустым `Levels`, удаление в R_QUOTES — `Buy`/`Sell` = `-1` с реальной ценой. Подробности и рекомендации потребителям — `docs/protocol/alltrades.md`, раздел «Поведение потока событий»; source-уровни не смешивать с главным стаканом (`Source == ""`).
- **Гранулярность `<quotes>` как у DLL:** живые ответы RQ_MAIN содержат несколько записей 0x07/0x5c; `native.Connector` теперь собирает все `*model.Quotes` одного ответа в один XML-колбэк `<quotes>` (обычные уровни раньше source), как DLL (O); `Client.Poll`/`Run` по-прежнему отдают типизированные события по записям/изменениям. Живой RE-4 (прод, read-only) подтвердил TQCB/TQOB/TQOY, yield, удаления `qty=-1` и AmBOOK; подробности и оставшиеся **I** (единицы yield внешней сверкой, reserved-биты/clear живьём не встретились) — `docs/protocol/alltrades.md` и `native/records/testdata/quote-bond.md`.
- **Reserved-биты flags AmBOOK** (например, `0x40`, `0x80`) намеренно игнорируются: разбор проверяет только перечисленные биты (D), смысл reserved не восстановлен (I). Живой RE-4 видел только `0x04/0x05/0x0d/0x1c/0x1d`; неизвестный бит всё ещё может вызвать тихую рассинхронизацию внутри записи — ограничение зафиксировано в `docs/protocol/alltrades.md` и `native/records/testdata/quote-bond.md`.
- **`<source>` не экранируется** в `<quotes>` — как у DLL (asm D; O-фикстуры без спецсимволов, поведение на `<`/`&` и сырых сетевых байтах I). `xmlcompat.QuotesXML`/C ABI сохраняют fidelity, но такой XML следует считать недоверенными данными и не встраивать в HTML; типизированные события `model.Quotes` безопаснее для разбора (экспортёр ClickHouse читает события, не XML).

## Сборка и проверки

```bash
make verify            # gofmt, vet, build, кросс-сборки CGO_ENABLED=0, go test -race ./...
make rust-verify       # Rust-клиент (rust/): golden с Go, fmt, clippy, тесты, publish --dry-run
make rust-golden       # перегенерировать golden-файлы Rust-клиента из Go
make re-check          # готовность окружения RE (Ghidra/Wine/секреты), секреты не печатает
make cabi cabi-test    # C ABI на текущей ОС (нужен C-компилятор)
make cabi-conformance  # C5: сценарии против эталонной DLL
make help              # все цели
```

## Релизы

- **Go-модуль:** тег `vX.Y.Z` запускает [`.github/workflows/go-release.yml`](.github/workflows/go-release.yml):
  `make verify`, changelog из Conventional Commits (`.cliff.toml`) и GitHub Release с этим
  описанием; модуль подключается как `go get github.com/kmlebedev/txmlconnector-native@vX.Y.Z`.
- **Rust-крейт:** тег `rust-vX.Y.Z` запускает
  [`.github/workflows/rust-release.yml`](.github/workflows/rust-release.yml) и публикует
  крейт в crates.io.
- **C ABI:** тег `compat-v*` собирает
  [`.github/workflows/compat-release.yml`](.github/workflows/compat-release.yml)
  (linux amd64/arm64, windows amd64, macOS arm64/amd64 + `SHA256SUMS`) и публикует
  GitHub Release.

## Обновление DLL

Новая версия `txmlconnector64.dll` → [docs/dll-update.md](docs/dll-update.md) (скилл
`.claude/skills/dll-update`): триаж бинаря, перенос карт Ghidra, оракул по фикстурам, правка
`native/`, живая проверка, релиз.

## Безопасность

Логин и пароль — только из окружения (`TC_LOGIN`, `TC_PASSWORD`; для RE — `~/re/demo.env` вне
репозитория). Фикстуры обезличены. Торговые команды против живого сервера — только осознанно, на
демо-счёте.
