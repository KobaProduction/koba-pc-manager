pub(crate) fn default_caption(primary: bool, identity: u8) -> Option<(&'static str, &'static str)> {
    Some(match (primary, identity) {
        (true, 1) => ("Preset", "Пресет"),
        (true, 2) => ("Minimum", "Минимальный"),
        (true, 3) => ("Maximum", "Максимальный"),
        (true, 4) => ("Main", "Основной"),
        (false, 1) => ("Power", "Питание"),
        (false, 2) => ("Economy", "Экономия"),
        (false, 3) => ("Performance", "Производительность"),
        _ => return None,
    })
}
