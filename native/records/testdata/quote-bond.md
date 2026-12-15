# Облигационные R_QUOTES и AmBOOK `<source>`: фикстуры (task 1)

Дата: 2026-12-15. Эталон: `txmlconnector64-6.47.2.26.4.dll`
(SHA-256 `a197e2625e53c0df453687ae1b20ef2ae1a05e034cd20c424a7014b0c9726342`),
запуск под Wine 11.21 через `tools/re/run_dll.sh` против офлайн-оракула
(`tools/replay-server`, RE-3). Секреты и счёт не использовались: в оракуле
синтетический логин/пароль `TESTLOGIN`/`TESTPASS`, сырые логи вне git (`/tmp`).

## Методика RE-3 (O)

1. `quote-bond-startup.hex` — `startup-demo.hex` (рыночные справочники демо,
   без полей счёта) с добавленной синтетической доской `TQOY` (номер 61).
   Реальный номер `TQOY` в демо-сессии не проверялся (I): Go-клиент берёт
   номер и код из RQ_STARTUP, поэтому фикстура тестирует и TQOY.
2. `quote-bond-catalog.hex` — синтетический RQ_MAIN-снапшот: `R_DATE`, три
   `R_SEC_NEW` (Kind=1 «Облигации») и `0x05`:
   - `TQOB` board 40: secid 0x7101 (28929), `TESTBOND1`, decimals 4, lotsize 10;
   - `TQCB` board 56: secid 0x7102 (28930), `TESTBOND2`, decimals 4, lotsize 1;
   - `TQOY` board 61: secid 0x7103 (28931), `TESTBOND3`, decimals 4, lotsize 1.
3. `quote-bond-{tqob,tqcb,tqoy}.hex` — RQ_MAIN payload из шести записей для
   одной бумаги:
   - 4× `R_QUOTES` (0x07): snapshot (3 уровня), delta (2), deletion
     (`qty=-1`, цена положительная), уровень с `price=0` и `qty>0` (не удаление);
     у всех уровней есть обязательное для облигаций поле yield;
   - 2× `AmBOOK` (0x5c): две исходные строки source-книги (bid/ask с source
     и yield), затем замена bid-строки (новые price/qty/source/yield) и
     удаление ask-строки (qty=0 → DLL выдаёт `<sell>-1</sell>` со старой ценой
     и source).
4. Оракул проиграл каталог+снапшот, после `RQ_SUBSCRIBE` подмешал payload и
   выдал XML. Эталон — `quote-bond-{tqob,tqcb,tqoy}-dll.xml` (побайтное
   совпадение порядка, цен, yield, source и удалений).
   Команды воспроизведения (пример, вне репозитория):
   `tools/re/py/replay_server.py <dump> <port> --inject quote-bond-tqob.hex --after 10`
   и `tools/re/run_dll.sh` с `<command id="subscribe"><quotes><secid>28929</secid></quotes></command>`.

## Подтверждённые факты (O)

- Поля `<quotes>`: `secid`, `board`, `seccode`, `<price>` (масштаб decimals
  режима), `<yield>` (сырое целое из L), `<buy|sell>` (сырое L или `-1`).
- Удаление (PDF 4.9): сторона с wire qty `-1`; цена сохраняется как прислана.
  `price < 1` (в т.ч. 0 или отрицательная) **не** удаление: DLL пишет в лог
  `SignPrice set`, выставляет флаг доски `+0x40 = 2`, но XML печатает цену
  как есть и фактический qty (`<price>0.0</price><buy>5</buy>` в фикстуре).
- `AmBOOK` (0x5c): `<source>` выводится до `<price>`:
  `<quote secid="N"><board>…</board><seccode>…</seccode><source>MMBR</source>`
  `<price>…</price><yield>…</yield><buy|sell>…</buy|sell></quote>`.
  Замена строки source-книги даёт сначала удаление старого уровня (`-1` с
  прежними ценой/доходностью/source), затем новый уровень; `qty=0` удаляет
  строку из отсортированной книги (только удаление); clear-запись
  (`flags&3 == 2`) уровней в XML не печатает (отдельный clear-кадр даёт пустой
  `<quotes></quotes>`).
- **Line-массив AmBOOK после `qty=0` — tombstone (O, RE-3).** Строка с `qty=0`
  остаётся в line-массиве своей стороны, размер массива не уменьшается:
  - следующий индекс (`line == size`) добавляет новую строку (в
    `quote-bond-ambook-index.hex`: `ask line 1` сразу после удаления `ask line 0` принимается);
  - повторное обращение к удалённому индексу заменяет tombstone: DLL выдаёт
    только новый уровень без старого `-1` (`ASK2` на `ask line 0`);
  - индекс `> size` игнорируется с логом `ERR PutBook: line X > ASK size Y`,
    но остальные уровни той же записи обрабатываются (`BID2` после
    отклонённого `ask line 3`); Go `AmBookBook.Apply` повторяет это поведение.
- В одном ответе RQ_MAIN DLL сначала выводит обычные уровни R_QUOTES, затем
  source-уровни AmBOOK (в порядке событий); все `<quote>` одного ответа собираются
  в один колбэк `<quotes>` (O, `quote-bond-*-dll.xml`; см. живой RE-4 ниже).

## Reserved flags, escaping и граница использования

- **Reserved-биты flags AmBOOK намеренно игнорируются — D, I (ограничение).**
  Декодер `FUN_1803bea70` (D) проверяет только `0x01` (сторона),
  `flags & 0x03 == 2` (clear), `0x04` price, `0x08` quantity, `0x10` source,
  `0x20` yield; старшие/reserved-биты (например, `0x40`, `0x80`) не
  контролируются. O/S-записей с ненулевыми reserved-битами не было, их смысл
  не восстановлен (**I**). Живой RE-4 (S, прод, 2026-12-15) видел только
  flags `0x04/0x05/0x0d/0x1c/0x1d`, reserved-биты не встретились.
  Неизвестный reserved-бит может означать неучтённое поле и вызвать тихую
  рассинхронизацию внутри записи — ограничение сохраняется; reject на
  `flags & 0xC0 != 0` не вводится (только документация).
- **`<source>` вставляется без XML-экранирования — D, I (fidelity).** DLL
  пишет `[Z4 source]` в `<source>…</source>` как есть (asm
  `0x1800fb198`/`0x1800fb459`; D); `board`/`seccode` экранируются.
  В O-фикстурах source `MMBR`; поведение при `<`, `&`, `>` и сырых сетевых
  байтах в Z4 не проверялось O/S (**I**) — возможна невалидная разметка.
  `xmlcompat.QuotesXML` и C ABI намеренно повторяют DLL. Граница: XML
  `<quotes>` — недоверенные данные из сети, не встраивать в HTML/другую
  разметку; для программного разбора использовать типизированные события
  `model.Quotes`/`Quote.Source` (экспортёр ClickHouse потребляет события, не
  XML).

## Release note / публичный API (2026-12-15)

- `records.AmBookLevel`: имена полей прежние, семантика изменилась (D/O) —
  `Byte` теперь индекс строки в line-массиве стороны, `Int1` price,
  `Int2` quantity, `Text` source, `Int3` yield; биты flags:
  `0x01` сторона, `flags & 0x03 == 2` clear, `0x04` price, `0x08` quantity,
  `0x10` source, `0x20` yield (прежняя раскладка `0x02/0x04/0x08/0x10`
  недействительна).
- `records.QuoteLevel` получил `Yield *int`; `Deleted` теперь означает wire
  qty `-1`, а не `price < 1`; добавлены `ParseQuotesWithCatalog` и
  `RecordsWithCatalog`.
- Код, собранный со старыми именами, не получит ошибку компиляции, но
  увидит другие значения/раскладку. Изменение публичного API требует bump
  версии модуля и уведомления потребителя `txmlconnector` в PR native
  (AGENTS.md §1). Изменения потока событий `Client.Poll` (AmBOOK-события,
  clear, удаления) — `docs/protocol/alltrades.md`, «Поведение потока событий».

## Живой RE-4 на проде (S, read-only, 2026-12-15)

Демо-учётка из `~/re/demo.env` отклонена сервером кодом 2 («Неверный
идентификатор, пароль или Touch Memory») одинаково для native и DLL; по
указанию пользователя прогон выполнен на проде тем же read-only сценарием
(connect/login, startup/snapshot, subscribe quotes/quotes+alltrades, logout;
торговых команд не было). Сырьё — вне git (`~/re/pr7-re4/`), данные счёта в
документацию не вносились.

- **Облигации TQCB/TQOB/TQOY (S).** На проде присутствуют все три доски
  (TQCB=76, TQOB=85, TQOY=88 в сессии). Подписка `<quotes>`+`<alltrades>`
  (маска 0x06) на `TQOB:SU26247RMFS5`, `TQCB:RU000A10A8E8` (lotsize=1000),
  `TQOY:RU000A10GEU5`, `TQCB:RU000A1057S2` принята; за 150 с пришло 59
  записей 0x07 (256 уровней): все уровни с непустым `yield`, 51 удаление
  `qty=-1` с сохранённой ценой, `price<1` не встретилось, 8 сделок по
  SU26247RMFS5 (qty 1/6/10), `UnknownRecords=0`, последний C>S-кадр —
  `RQ_LOGOUT`. Yield сырой: 247..1743; для SU26247RMFS5 1740..1743 при цене
  76.86–76.97, для RU000A10GEU5 659..915 при 100.18–105.0, для
  RU000A10A8E8 360..876 при 98.25–106.7, для RU000A1057S2 247..1345 при
  95.43–103.0; деление на 100 даёт правдоподобные проценты, но внешней
  сверки не было — единицы yield остаются **I**.
- **Qty (S/I).** DLL не масштабирует qty по `lotsize`: `RU000A10A8E8` с
  lotsize=1000 имеет qty уровней 1..3999, `SU26247RMFS5` с lotsize=1 — qty
  1..8497 и сделки 1/6/10. Значения 1..3999 у бумаги с lotsize=1000
  согласуются с «штуками бумаг», а не с лотами; прямых сделок по ней не
  было — строгое подтверждение через сделку остаётся **I**. Сырой qty
  сохраняется; производные RUB/ёмкость до подтверждения единиц запрещены.
- **AmBOOK и начальная загрузка (S).** В трёх прод-сессиях (idle 25 с без
  подписки, bonds 150 с, AmBOOK 90 с) в первичной загрузке и без подписки
  записей 0x5c не было. В 90-секундной сессии с подпиской `<quotes>` на
  `MCT:HYDR`, `TQBR:HYDR`, `TQBR:SBER`, `TQOY:RU000A10GEU5` пришло 19
  записей 0x5c (56 уровней) — все на подписанный secid 3153 (`MCT:HYDR`):
  первичный source-снимок 22 строки (11 bid + 11 ask, flags 0x1c/0x1d,
  source ARCX, BATS, BATY, EDGA, EDGX, EPRL, IEXG, MEMX, XNAS, XNYS, XPHL),
  далее обновления flags 0x04/0x05/0x0d (цена/qty/source накладываются на
  старую строку; native выдавал пару удаление+новый). Reserved-биты, clear
  (`flags&3==2`) и `qty=0`-удаления живьём не встретились. В наблюдаемых
  сессиях AmBOOK приходил только после подписки и только по подписанному
  secid; native по-прежнему не фильтрует AmBOOK по подпискам.
- **Гранулярность колбэков (S/O).** Живые ответы RQ_MAIN многозаписные: в
  bond-сессии 7 ответов с >1 записью 0x07 (до 4), в AmBOOK-сессии 21 ответ
  с >1 0x07 (до 10) и 7 ответов с 0x07+0x5c; первый ответ после подписки —
  10 записей 0x07 + одна 0x5c на 22 уровня. DLL собирает все `<quote>`
  одного ответа в один колбэк `<quotes>` (O, `quote-bond-*-dll.xml`),
  сначала обычные уровни, затем source. Native `Connector` теперь батчит
  `*model.Quotes` одного ответа (`QuotesXMLBooks`, обычные раньше source);
  тесты `TestConnectorQuotesBatchPerReply`,
  `TestConnectorQuotesBatchNormalBeforeSource`. `Client.Poll`/`Run`
  сохраняют типизированные события по записям/изменениям уровня.

## Файлы

| Файл | Что внутри |
|---|---|
| `quote-bond-startup.hex` | RQ_STARTUP демо + синтетическая доска TQOY (61) |
| `quote-bond-catalog.hex` | R_DATE + 3× R_SEC_NEW (TQOB/TQCB/TQOY) + 0x05 |
| `quote-bond-tqob.hex`, `quote-bond-tqcb.hex`, `quote-bond-tqoy.hex` | RQ_MAIN payload: 4× R_QUOTES + 2× AmBOOK |
| `quote-bond-ambook-index.hex` | TQOB AmBOOK: удаление ask line0 (qty=0) → ask line1 → обновление ask line0 → bid line1 → отклонённый ask line3 + валидный bid line2 |
| `quote-bond-*-dll.xml`, `quote-bond-ambook-index-dll.xml` | эталонные `<quotes>` callbacks DLL |
