//! Port of `native/session/errortable.go` and the login table of `login.go`.

/// Returns the DLL text for a login error code (UTF-8, typos kept as in the DLL), or `None`
/// when the DLL has none for it. The login error table is FUN_1801043f0 (switch on the code;
/// texts at 0x18082e610..0x18082e860). Code 14 (0x0e) is the server's own text, 0x753a and up
/// are local socket/connector errors.
pub(crate) fn login_error_text(code: i32) -> Option<&'static str> {
    Some(match code {
        1 => "Ошибка подключения",
        2 => "Неверный идентификатор, пароль или Touch Memory",
        3 => "Вы не имеете прав на подключение к данному серверу",
        4 => "Пользователь с таким идентификатором уже подключен к серверу",
        5 => "Unpermitted IP address",
        6 => {
            "На данный момент исчерпаны все лицензии на подключение к черверу. Обратись в службу поддержки брокера."
        }
        7 => "Ваша версия программы критично устарела. Установите новую версию.",
        8 => "Сервер не доступен",
        9 => "Ошибка криптосистемы",
        10 => "Истек или не начался период действия ключа ЭЦП",
        11 => "Не найден или неверный сертификат ключа ЭЦП",
        12 => "Не найден сертификат для ключа обмена",
        13 => "Данный тип криптопровайдера не поддерживается сервером",
        _ => return None,
    })
}

/// Returns the RU text of one internal DLL error code (codes 0..66, RU column of
/// docs/protocol/errors.md, D). EN resources are not present in the DLL (I), so the Russian
/// text is the default; the language selector is not supported yet (I) and RU is used for any
/// locale.
#[cfg(test)]
pub(crate) fn internal_error_text(code: i32) -> Option<&'static str> {
    Some(match code {
        0 => "Ошибка форматирования сообщения.",
        1 => "Не выполнен метод Start().",
        2 => "Лог-файл \"%s\" ошибка открытия %u.",
        3 => "Библиотека остановлена.",
        4 => "Вне расписания соединений.",
        5 => "Соединение с сервером не установлено.",
        6 => "Не загружены рыночные данные.",
        7 => "Восстановление потерянного соединения.",
        8 => "Неверное значение параметра '%s'.",
        9 => "Нет соединения с сервером.",
        10 => "Неверные значения параметров '%s' и/или '%s'.",
        11 => "Недопустимое сочетание параметров '%s' и '%s'.",
        12 => "Торговые операции в инструменте не доступны для клиента.",
        13 => "Неизвестный код юниона.",
        14 => "Клиент не соответствует юниону.",
        15 => "Нет подходящего счёта для торговли этим инструментом.",
        16 => "Неоднозначность торгового счёта. Нужно явно указать код клиента.",
        17 => "Неизвестный код клиента.",
        18 => "Неизвестный код юниона.",
        19 => "Должен быть указан клиент и/или юнион.",
        20 => "Неверное значение параметра 'dPrice' для рыночной заявки.",
        21 => "Клиент не допущен к торгам.",
        22 => "Торговые операции по инструменту недоступны.",
        23 => "Недопустимое значение параметра '%s' для данного инструмента.",
        24 => "Неверное значение параметра '%s' - слишком много значащих цифр в дробной части.",
        25 => "Неверное значение параметра '%s' - недопустимый шаг цены.",
        26 => "Неверное значение параметра '%s' - недопустимый шаг для данного значения цены.",
        27 => "Неверное значение параметра '%s' - инструмент '%.33s'.",
        28 => "Юнион не найден.",
        29 => "Неверные значения параметров '%s' / '%s' / '%s'.",
        30 => "Неверные значения параметров '%s' / '%s'.",
        31 => "Недопустимый тип транзакции для данного инструмента.",
        32 => "Недопустимое значение параметра '%s' для данной транзакции.",
        33 => "Значения параметров 'szOldPWD' и 'szNewPWD', 'byOldTM' и 'byNewTM' одинаковы.",
        34 => "Неверный пароль/ТМ.",
        35 => "Неверный запрос для данного сервера.",
        36 => "Неверный формат запроса.",
        37 => "Заявка отменена",
        38 => "Время действия заявки истекло.",
        39 => "Отклонено Брокером",
        40 => "Отклонено Биржей.",
        41 => "Истек срок выставления заявки.",
        42 => "Заявка снята.",
        43 => "SL: защитное время.",
        44 => "SL исполнен.",
        45 => "TP: защитное время.",
        46 => "TP исполнен.",
        47 => "TP: режим коррекции.",
        48 => "Ожидание связанной заявки.",
        49 => "TP: режим коррекции, защитное время.",
        50 => "Статус заявки не определен.",
        51 => "Заявка отклонена Партнером.",
        52 => "Не наступило время активации.",
        53 => "Заявка снята Биржей.",
        54 => "Неактивная заявка.",
        55 => "Запрос на снятие данной заявки не был передан на Биржу за отведенное время.",
        56 => "Нет данных.",
        57 => "Юнион '%s': Юникат %d не найден.",
        58 => "Юнион '%s' Юникат %d: Шаблон %d не найден.",
        59 => "Клиент '%s' Маркат %d: Шаблон %d не найден.",
        60 => "Клиент '%s' не допущен к торгам.",
        61 => "Соединение с сервером не установлено после останова сервера.",
        62 => "Вне расписания соединений после останова сервера.",
        63 => "Дублирование идентификатора '%s' (%d).",
        64 => "Неверное значение параметра '%s' (%d).",
        65 => "Неоднозначность номера заявки. Нужно явно указать код инструмента.",
        66 => "Недопустимое значение параметра транзакции '%s' для данного сервера.",
        _ => return None,
    })
}

/// Renders the DLL `"{%d} %s"` form used for library errors (docs/protocol/errors.md, D);
/// unknown codes are not formatted.
#[cfg(test)]
pub(crate) fn format_internal_error(code: i32) -> Option<String> {
    internal_error_text(code).map(|text| format!("{{{code}}} {text}"))
}

/// Returns the RU text of the RQ_TRANSACT server codes 1..6 (O). Codes 7..66 are not recovered
/// (I) and render as Unknown error.
pub(crate) fn transaction_error_text(code: u8) -> Option<&'static str> {
    Some(match code {
        1 => "Клиент не допущен к торгам.",
        2 => "Трейдер не допущен к торгам.",
        3 => "Клиент не обслуживается данным Трейдером.",
        4 => "Сделки с собой запрещены.",
        5 => "Попытка снять несуществующую заявку.",
        6 => "Транзакции не разрешены.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the DLL internal table (codes 0..66) from docs/protocol/errors.md and pins every
    /// RU row, not just a couple of samples.
    #[test]
    fn internal_error_table() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/errors.md");
        let Ok(doc) = std::fs::read_to_string(path) else {
            eprintln!("errors.md not available, skipping");
            return;
        };
        let mut want = std::collections::BTreeMap::new();
        let mut inside = false;
        for line in doc.lines() {
            if line.starts_with("## Внутренняя таблица кодов DLL") {
                inside = true;
                continue;
            }
            if inside && line.starts_with("## ") {
                inside = false;
            }
            if !inside {
                continue;
            }
            // Rows look like `| 12 | text | ...`.
            let Some(rest) = line.strip_prefix("| ") else {
                continue;
            };
            let Some((num, rest)) = rest.split_once(" | ") else {
                continue;
            };
            let Ok(code) = num.parse::<i32>() else {
                continue;
            };
            if !(0..=66).contains(&code) {
                continue;
            }
            // The text ends at the first closing ` |` (the regexp is non-greedy in Go).
            let text = rest.split(" |").next().unwrap();
            want.insert(code, text.to_owned());
        }
        assert_eq!(want.len(), 67, "docs internal table = {} codes", want.len());
        for code in 0..=66 {
            let w = &want[&code];
            assert_eq!(internal_error_text(code), Some(w.as_str()), "code {code}");
            assert_eq!(
                format_internal_error(code),
                Some(format!("{{{code}}} {w}")),
                "format {code}"
            );
        }
        assert_eq!(internal_error_text(67), None);
        assert_eq!(internal_error_text(-1), None);
        assert_eq!(format_internal_error(999), None);
    }

    #[test]
    fn login_error_text_table() {
        let cases = [
            (1, Some("Ошибка подключения")),
            (2, Some("Неверный идентификатор, пароль или Touch Memory")),
            (5, Some("Unpermitted IP address")),
            (
                13,
                Some("Данный тип криптопровайдера не поддерживается сервером"),
            ),
            (14, None),
            (0, None),
        ];
        for (code, want) in cases {
            assert_eq!(login_error_text(code), want, "login_error_text({code})");
        }
    }

    #[test]
    fn transaction_error_table() {
        assert_eq!(
            transaction_error_text(1),
            Some("Клиент не допущен к торгам.")
        );
        assert_eq!(transaction_error_text(6), Some("Транзакции не разрешены."));
        assert_eq!(transaction_error_text(0), None);
        assert_eq!(transaction_error_text(7), None);
    }
}
