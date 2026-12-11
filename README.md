# VPN Client

macOS-клиент для подключения к готовым профилям 3x-ui. Доступен отдельный экспериментальный клиент на GPUI с Tauri-админкой; исходный Tauri-клиент сохраняется. Панель 3x-ui работает на Linux; клиент получает из неё список профилей и запускает Xray на Mac. Клиент поддерживает VLESS с TLS/XHTTP, TCP Reality и Hysteria 2. Клиент не устанавливает и не разворачивает саму панель.

## Режим подключения

Основной режим — глобальный TUN через Xray. Системный proxy/SOCKS-прототип больше не является основным способом подключения. После первого подтверждения macOS клиент устанавливает `vpn-tun-helper` как root LaunchDaemon. Helper запускает и останавливает Xray, управляет выбранной DNS-службой и восстанавливает исходный DNS после отключения или обнаружения падения Xray. Helper и Xray должны быть включены в app bundle в `Contents/Helpers/`.

Установка или обновление helper-а требует системной авторизации macOS. Пароль не сохраняется приложением. После установки приложение общается с helper-ом через Unix-сокет, доступный только UID установленного пользователя. Helper сверяет версию протокола с версией приложения и при несовпадении запрашивает переустановку с системной авторизацией.

## Модель доверия

Сокет ограничен одним UID, но это не изолирует приложение от других процессов того же пользователя: любой процесс с этим UID может отправить helper-у команду `start` и попросить направить системный трафик через произвольный VLESS-сервер. Секреты конфигурации хранятся в локальных файлах с ограниченными правами; запущенный root-helper держит активную Xray-конфигурацию в каталоге, доступном только root. Не запускайте под тем же macOS-аккаунтом недоверенные программы.

Helper ведёт root-журналы процесса и DNS в `/Library/Application Support/VpnClientHelper`. При восстановлении он сравнивает текущий DNS с исходным и применённым состояниями: если DNS изменился извне, helper оставляет настройки и журнал на месте, чтобы не перезаписать пользовательские изменения. Если Xray завершается неожиданно, helper удаляет запись и конфигурацию процесса и пытается восстановить DNS.

## Запуск и сборка

### Native Shell: macOS и Windows

Для обеих платформ нужны Rust и Native Shell CLI 0.9.0. Из корня репозитория можно проверить клиент командами `nsh check native-shell-client` и `nsh test native-shell-client`.

На macOS установите Xcode Command Line Tools и подготовьте исполняемый Xray в `dist/xray-26.11.9/xray` вместе с `geoip.dat` и `geosite.dat`. Можно указать другие пути через `XRAY_BIN` и `GEO_DIR`. Скрипт использует архитектуру текущего Mac:

```sh
./scripts/build-nsh-pkg.sh
```

Результат — `dist/VPNClientNSH-<версия>.pkg`. При первом подключении приложение попросит разрешить установку системного VPN-компонента.

Для Windows x64 на macOS или Linux дополнительно нужны `cargo-xwin`, цель Rust `x86_64-pc-windows-msvc`, инструменты LLVM и команды `curl`, `unzip`, `zip`:

```sh
cargo install --locked cargo-xwin
rustup target add x86_64-pc-windows-msvc
./scripts/build-nsh-win.sh
```

Результат — `dist/VPNClientNSH-Setup-<версия>.msi` и `dist/VPNClientNSH-Windows-<версия>.zip`. Для MSI нужны `wixl` (msitools) и `makensis` (NSIS). Скрипт использует архивы Xray и Wintun из `dist/.win` или скачивает их при отсутствии; пути можно переопределить через `XRAY_ZIP` и `WINTUN_ZIP`. На Windows установите MSI и запустите клиент через ярлык: он запросит права администратора для TUN. Перед обновлением или удалением отключите VPN и закройте клиент. ZIP распакуйте целиком и запустите `Launch.exe`. Windows-клиент поддерживает импортированные конфигурации и подписки.

Для Android см. [инструкцию Android-клиента](android-client/README.md); для существующих GPUI, Tauri и Linux helper — команды ниже.

Запуск интерфейса для разработки:

```sh
cargo run --manifest-path gpui-client/Cargo.toml  # клиент
cargo run --manifest-path src-tauri/Cargo.toml --features admin-only  # новая админка
cargo run --manifest-path src-tauri/Cargo.toml  # исходный клиент
```

Сборка основного бинарного файла и привилегированного helper-а:

```sh
cargo build --release --bin vpn-core --bin vpn-tun-helper
cargo build --release --manifest-path src-tauri/Cargo.toml
cargo build --release --manifest-path gpui-client/Cargo.toml
```

Для сборки GPUI на macOS необходим Xcode с установленным Metal Toolchain. При необходимости задайте `DEVELOPER_DIR` и `TOOLCHAINS` для выбора Xcode и Metal. Установочный пакет создаётся скриптом `scripts/build-gpui-pkg.sh` и содержит VPNClientGPUI.app и VPNAdmin.app. Исходный пакет по-прежнему собирается скриптом `scripts/build-pkg.sh`.

Для полноценного TUN-запуска соберите app bundle и разместите в `Contents/Helpers/` исполняемые файлы `vpn-tun-helper` и Xray той же архитектуры, что и приложение. Оба файла и все каталоги на пути к ним должны принадлежать root и не разрешать запись группе или другим пользователям; символические ссылки запрещены. Иначе установка и обновление helper-а будут отклонены. Bundle должен включать корректный `Info.plist` и быть подписан в соответствии с выбранным способом распространения.

На Linux собираются `vpn-core` (MCP/CLI) и `vpn-tun-helper` (первая команда выше; GUI-клиентов под Linux нет). Helper ставится как root systemd-юнит и управляет TUN (`vpntunN`), маршрутами (через Xray) и `/etc/resolv.conf` с журналом побайтового восстановления (симлинк systemd-resolved возвращается как был):

```sh
cargo build --release --bin vpn-tun-helper
GOOS_LIST=linux GOARCH_LIST=amd64 tools/awgsocks/build.sh <amneziawg-go на коммите b5928ef>
sudo scripts/install-linux-helper.sh  # ставит бинари в /usr/local/lib/vpnclient, Xray (или XRAY_BIN) и юнит vpnclient-helper
```

В приложении задайте адрес уже работающей панели 3x-ui и загрузите профили. Токены панелей хранятся локально в `~/Library/Application Support/VpnClient/panel-tokens.json` с правами 0600; при первом обращении старые токены переносятся из Keychain. Клиентские профили сохраняются локально. Сертификат HTTPS-панели должен проходить стандартную проверку. Для панели, доступной только через SSH, настройте ключ и проверенный ключ сервера в `known_hosts`.

Релизный процесс — пакеты macOS/Windows/.deb, Android APK, публикация в GitHub Releases и проверка обновлений — описан в [`docs/release.md`](docs/release.md).

## MCP

Пакет приложения включает MCP-сервер `/Applications/VPNClient.app/Contents/Helpers/vpn-mcp` (в новом клиенте — `/Applications/VPNClientGPUI.app/Contents/Helpers/vpn-mcp`) с транспортом stdio. `vpn_connect` подключает выбранную конфигурацию либо профиль, указанный через `server_id`, `inbound_id` и `email`; `vpn_disconnect` отключает VPN. `install_3x_ui` устанавливает официальный 3x-ui через SSH и регистрирует панель в приложении; `uninstall_3x_ui` удаляет панель, её данные и соответствующую запись приложения. Эти команды принимают `host` и необязательный `username` (по умолчанию `root`), используют ключ `~/.ssh/id_ed25519_vpn_client` и проверенный `known_hosts`. `create_reality_client` создаёт inbound VLESS/TCP/Reality на порту 443 и клиента: параметры `host`, необязательные `email` и `sni`. Установочный вывод скрывается, так как может содержать пароль и API-токен. Для VPN-команд приложение должно быть запущено под тем же пользователем, что и MCP-сервер: связь идёт через локальный защищённый Unix-сокет. При первом подключении VPN может потребоваться системное подтверждение установки TUN-helper-а.

При проверке на тестовой машине сравните внешний IP до подключения, после `vpn_connect` и после `vpn_disconnect`. Для безопасного восстановления удалённого управления используйте отдельный канал доступа, который останется доступен при смене маршрутов. Смена IP проверяет внешний адрес конкретного запроса и не заменяет проверки DNS и IPv6.

## TUI-монитор

TUI `vpn-tui` показывает подключение, скорость и журнал без GUI: опрашивает helper-сокет напрямую (`status`/`stats` каждую секунду, хвост журнала каждые 5 секунд). В строке статуса виден внешний IP (ipify, обновляется каждые ~30 секунд и после каждого переключения). Список профилей (серверные + импортированные `awg://`/`vless://`/`hysteria2://`): `↑`/`↓` — выбор, `Enter` — ВКЛ (переключает туннель на месте; при ошибке helper оставляет прежний профиль), `d` — ВЫКЛ, `r` — обновить список. Запуск — `cargo run --bin vpn-tui`, выход — `q`/`Esc`. Флаги: `--once` (один снимок в stdout, удобно для скриптов), `--interval-ms 250–10000`, `--log-lines 0–50`. Без TTY (пайп) автоматически печатает один снимок.

## Проверки

```sh
cargo test
cargo check --manifest-path src-tauri/Cargo.toml
```
