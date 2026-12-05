# Koba PC Manager

<img src="assets/app-icon.svg" width="64" alt="Логотип Koba PC Manager" align="right">

[English](README.md) · [Русский](README.ru.md)

Koba PC Manager — нативное приложение на Rust для Windows и Linux. Интерфейс работает
на egui с отрисовкой OpenGL. Доступные функции зависят от компьютера.

- Менеджер и трей показывают состояние устройства, доступные настройки и пресеты.
- Фоновая пользовательская сессия отвечает за настройки, хоткеи, уведомления, NFC,
  интеграции Home Assistant и MCP.
- Системная служба отвечает за диагностику и подтверждённые операции с BIOS на Windows.
- Поддержка BIOS проверена на Xiaomi Redmi Book Pro 16 2024 (TM2309, BIOS RMAMT6B0P0A0A).

## Установка

Выберите пакет под свою систему и архитектуру. В Windows запустите установщик NSIS
и подтвердите UAC. В Ubuntu 24.04 или совместимой системе используйте
`sudo apt install ./<пакет>.deb`. В Fedora используйте `sudo dnf install ./<пакет>.rpm`.

Установщик Windows регистрирует службу и задачу входа пользователя. Пакеты Linux
используют системную службу и пользовательский сервис systemd. Обновление сохраняет
настройки, пресеты и подключения. Фоновая сессия продолжает работу после закрытия окна.

[Релизы](https://github.com/KobaProduction/koba-pc-manager/releases) ·
[Руководство](docs/user-guide.ru.md) · [Что проверено](docs/validation.ru.md)

## Сборка

Используйте закреплённый Rust, Python 3.12 или новее и зависимости из руководства
разработчика.

```powershell
# Windows, PowerShell 7
sh tools/verify-rust.sh
./tools/build-rust-installer.ps1
```

```sh
# Linux
sh tools/verify-rust.sh
sh tools/build-linux-packages.sh
```

Пакеты и файлы с идентификатором сборки сохраняются в `dist/`.

[Разработка](docs/development.md) · [Архитектура](docs/architecture.md) ·
[Порядок релизов](docs/releasing.md) · [Лицензии зависимостей](packaging/THIRD_PARTY_NOTICES.md) ·
[Лицензия MIT](LICENSE)
