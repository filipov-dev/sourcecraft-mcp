# HTTP-режим

`sourcecraft-mcp serve --http-config <файл>` запускает тот же MCP-сервер не через stdio, а как HTTP-сервис (Streamable HTTP). Он нужен, когда:

- агент работает на Linux-машине без графической сессии, где нет Keychain и Secret Service, и хранить токен в системном хранилище негде;
- MCP-клиент не запускает локальный процесс, а подключается к серверу по адресу.

Инструменты, уровни доступа, наборы и вырезание секретов — те же, что у stdio-сервера ([MCP-инструменты](tools.md)). Отличается то, откуда берётся токен, и то, что сервер не работает с локальными файлами.

## Как устроен токен

В HTTP-режиме **нет профилей и хранилища токенов**. Каждый HTTP-запрос агента несёт его токен SourceCraft в заголовке:

```text
Authorization: Bearer <токен>
```

- Без заголовка или с некорректным заголовком сервер отвечает `401 Unauthorized` с `WWW-Authenticate: Bearer` и не передаёт запрос в MCP.
- Токен читается заново из каждого запроса и используется только для вызовов SourceCraft API, сделанных в ответ на этот запрос. Сервер не хранит его ни в памяти между запросами, ни на диске, не пишет в логи и не возвращает в ответах и ошибках (если API отразил токен в ответе, он заменяется на `***`).
- Токен уходит только на адрес SourceCraft API из файла настроек (`base_url`). Редиректы на другие хосты не выполняются, произвольные URL `api_request` не принимает.
- Сервер работает без сессий: каждый запрос обрабатывается независимо, поэтому разные агенты с разными токенами могут работать с одним сервером одновременно.

### Модель угроз

Токен лежит в конфигурации MCP-клиента, и агент может его прочитать. Поэтому в HTTP-режиме:

- **настоящая граница — роли токена в SourceCraft.** Выдавайте каждому агенту свой токен с минимальными ролями, которых хватает для его задач. Такой токен можно отозвать, не затрагивая остальных;
- уровень доступа и наборы сервера и вырезание секретов — **страховка от ошибок агента, а не граница безопасности**: агент, который знает токен, может обратиться к SourceCraft API и в обход сервера;
- сервер на loopback (по умолчанию) доступен только процессам этой машины. За её пределами токены идут открытым текстом, поэтому снаружи сервер должен быть доступен только через TLS (reverse proxy) или в доверенной сети.

Если важно, чтобы агент не видел токен, используйте stdio-сервер: там токен хранится в системном хранилище и агенту недоступен ([Безопасность](security.md#токен)).

## Отличия от stdio

| | stdio (`serve`) | HTTP (`serve --http-config`) |
| --- | --- | --- |
| Токен | Системное хранилище, профиль `--profile` | Заголовок `Authorization` каждого запроса |
| Настройки | Профиль, меняются в `sourcecraft-mcp ui`; права на macOS одобряет владелец | Файл настроек, без одобрения |
| Локальные файлы | В разрешённых каталогах (`allow_path` профиля) | Выключены |
| Инструкции о CLI `secret` | Есть | Нет |
| [Пользовательские инструменты](tools.md#пользовательские-инструменты) | `tools.toml` рядом с профилями и `tools_file` профиля | Только `tools_file` файла; вызовы идут с токеном агента |
| Динамические наборы | `dynamic_toolsets` профиля | Нет: сервер не хранит сессий |

Локальные файлы выключены, потому что сервер работает не на машине агента: путь из аргумента указывал бы на файл сервера. Поэтому в HTTP-режиме:

- инструменты загрузки вложений (`upload_issue_attachment`, `upload_issue_comment_attachment`, `add_release_asset_attachment`) не регистрируются;
- у `api_request` нет аргументов `body_file`, `content_type` и `save_to`;
- у `secret_set` нет `value_file`: значение передаётся только в `value`, то есть через диалог с агентом;
- `secret_copy` копирует только между репозиториями (`sc://…`): системное хранилище машины сервера агенту не принадлежит, поэтому источники `keychain://` отклоняются и в описании инструмента не упоминаются.

`--profile` вместе с `--http-config` — ошибка запуска. Полей `allow_path`, `allow_keychain_source` и `dynamic_toolsets` в файле нет: динамическим наборам нужна сессия, в которой хранится список включённых наборов, а HTTP-сервер работает без сессий.

### Права доступа

Уровень доступа HTTP-сервера задаёт только поле `access` файла настроек; без него — только чтение. Там же — раскрытие значений секретов и адрес API. Права профиля и их одобрение на macOS, которые ограничивают stdio-сервер ([права и одобрение](cli.md#права-и-одобрение)), здесь не действуют:

- профилей нет: сервер не читает ни `profiles.toml` и `tools.toml` пользователя, ни системное хранилище и обычно работает в контейнере или на другой машине, где их и нет;
- у сервера нет своего токена, который нужно было бы защищать: токен присылает агент, и всё, что сервер может сделать, агент может сделать этим токеном и напрямую.

Поэтому настройки доступа здесь — страховка от ошибок агента, а границу задают роли токена ([модель угроз](#модель-угроз)).

## Файл настроек

Все настройки HTTP-сервера — в одном файле TOML, который читается при запуске. После изменения перезапустите сервер. Все поля необязательны: пустой файл — только чтение со всеми наборами на `127.0.0.1:8765`. Неизвестное поле или неверное значение — ошибка запуска. Токенов в файле нет: их передают агенты. Менять файл должен только владелец сервера: на адрес `base_url` уходят токены всех агентов.

```toml
listen = "127.0.0.1:8765"
allowed_hosts = ["mcp.example.com"]
allowed_origins = ["http://localhost:6274"]

access = "write"
toolsets = ["issues", "repository-pullrequest"]
tools_file = ["/etc/sourcecraft-mcp/tools.toml"]
allow_secret_values = false
base_url = "https://api.sourcecraft.tech"

timeout = 60
max_response_bytes = 262144
max_request_bytes = 4194304
log_level = "info"
```

| Поле | По умолчанию | Назначение |
| --- | --- | --- |
| `listen` | `127.0.0.1:8765` | IP-адрес и порт. Адрес не loopback — предупреждение в stderr: нужен TLS. |
| `allowed_hosts` | — | Дополнительные допустимые значения заголовка `Host`: `имя` (любой порт) или `имя:порт`. |
| `allowed_origins` | — | Допустимые `Origin` браузерных клиентов, например `http://localhost:6274`. |
| `access` | `read` | Уровень доступа: `read`, `write` или `destructive` ([уровни доступа](tools.md#уровни-доступа)). |
| `toolsets` | все | [Наборы инструментов](tools.md#наборы-инструментов); пустой список и `["all"]` — тоже все. |
| `tools_file` | — | Файлы [пользовательских инструментов](tools.md#пользовательские-инструменты). Относительный путь считается от рабочего каталога сервера. |
| `allow_secret_values` | `false` | Показывать значения секретов, если вызов явно просит ([раскрытие значений](security.md#раскрытие-значений)). |
| `base_url` | `https://api.sourcecraft.tech` | Адрес SourceCraft API: `https`, а для loopback — и `http`. |
| `timeout` | `60` | Таймаут одного запроса к API в секундах. |
| `max_response_bytes` | `262144` (256 КиБ) | Предел ответа API, который возвращается агенту. |
| `max_request_bytes` | `4194304` (4 МиБ) | Предел тела запроса MCP; больший запрос — `413 Payload Too Large`. |
| `log_level` | `SOURCECRAFT_MCP_LOG`, затем `RUST_LOG`, затем `warn` | Уровень или фильтр логов в stderr. |

### Переход с прежних версий

Флагов для этих настроек у `serve` больше нет: запуск с `--http` или другим прежним флагом — ошибка. Перенесите флаги в файл и запускайте `sourcecraft-mcp serve --http-config <файл>`:

| Прежде | Поле |
| --- | --- |
| `--http` | не нужно, HTTP-режим включает `--http-config` |
| `--listen` | `listen` |
| `--allowed-host` | `allowed_hosts` (список) |
| `--allowed-origin` | `allowed_origins` (список) |
| `--allow-write` | `access = "write"` |
| `--allow-destructive` | `access = "destructive"` |
| `--toolsets issues,secrets` | `toolsets = ["issues", "secrets"]` |
| `--tools-file` | `tools_file` (список) |
| `--allow-secret-values` | `allow_secret_values = true` |
| `--base-url`, `SOURCECRAFT_BASE_URL` | `base_url` |
| `--timeout` | `timeout` |
| `--max-response-bytes` | `max_response_bytes` |

Пользовательские инструменты из `tools.toml` рядом с `profiles.toml` HTTP-сервер больше не подключает: укажите этот файл в `tools_file`. Если контейнер запускался с флагами после имени образа или в `command` файла `compose.yaml`, уберите их и [примонтируйте файл](#docker). Регистрации клиентов по адресу менять не нужно.

## Запуск

### Бинарник

```bash
sourcecraft-mcp serve --http-config http.toml
# sourcecraft-mcp: MCP endpoint http://127.0.0.1:8765/mcp
```

`http.example.toml` рассчитан на контейнер и слушает все интерфейсы. Если берёте его для запуска без Docker, уберите из него `listen`.

Эндпоинты:

- `POST /mcp` — MCP (Streamable HTTP без сессий, ответы `application/json`); нужен токен. `GET` и `DELETE` отвечают `405`.
- `GET /health` — проверка готовности без токена: `{"status":"ok",…}`.

Сервер завершается по SIGINT и SIGTERM. Логи пишутся в stderr; уровень — `log_level`, иначе переменная `SOURCECRAFT_MCP_LOG`, затем `RUST_LOG`, затем `warn`.

### Защита от DNS rebinding

- **`Host`.** Принимаются только `localhost`, `127.0.0.1`, `::1`, конкретный адрес из `listen` и имена из `allowed_hosts`; остальные запросы получают `403`. За reverse proxy добавьте имя, которое proxy передаёт в `Host`.
- **`Origin`.** Запросы без `Origin` (обычные MCP-клиенты, не браузер) принимаются. Запрос из браузера с `Origin` принимается, только если origin указан в `allowed_origins`; по умолчанию такие запросы отклоняются (`403`).

### Docker

В репозитории есть `Dockerfile`: бинарник собирается в Alpine статически (musl), как бинарники релизов, без системных библиотек. Итоговый образ — минимальный `alpine`, из пакетов в нём только корневые сертификаты (`ca-certificates`) для проверки TLS SourceCraft API; непривилегированный пользователь, порт `8765`, `HEALTHCHECK` по `/health` через `wget` из BusyBox.

```bash
docker build -t sourcecraft-mcp .
docker run -d --name sourcecraft-mcp --restart unless-stopped \
  -p 127.0.0.1:8765:8765 sourcecraft-mcp
curl http://127.0.0.1:8765/health
```

Контейнер читает настройки из `/etc/sourcecraft-mcp/http.toml`. В образе лежит файл по умолчанию: `listen = "0.0.0.0:8765"`, только чтение. Чтобы изменить настройки, примонтируйте вместо него свой файл:

```bash
cp http.example.toml http.toml   # и измените настройки
docker run -d --name sourcecraft-mcp --restart unless-stopped \
  -v "$PWD/http.toml:/etc/sourcecraft-mcp/http.toml:ro" \
  -p 127.0.0.1:8765:8765 sourcecraft-mcp
```

Файл должен читаться пользователем с uid `10001` (например, права `0644`). Оставьте в нём `listen = "0.0.0.0:8765"`: на loopback контейнера снаружи не попасть. Из-за этого адреса сервер при запуске печатает предупреждение о TLS. Публикуйте порт на loopback хоста (`127.0.0.1:8765:8765`), а не на всех интерфейсах. Файлы из `tools_file` тоже нужно примонтировать.

Если к серверу обращаются другие контейнеры по имени (`http://sourcecraft-mcp:8765/mcp`), это имя должно быть в `allowed_hosts` (в `http.example.toml` оно есть).

### Docker Compose

`compose.yaml` в репозитории собирает образ и монтирует `http.toml` из того же каталога:

```bash
cp http.example.toml http.toml   # и измените настройки
docker compose up --build -d
docker compose logs -f sourcecraft-mcp
```

Без `http.toml` контейнер не запустится. Порт публикуется только на loopback хоста. После изменения настроек перезапустите сервер: `docker compose restart sourcecraft-mcp`.

### systemd

Настройки — в `/etc/sourcecraft-mcp/http.toml` (права `0644`: сервер работает от временного пользователя). Файл `/etc/systemd/system/sourcecraft-mcp.service` для бинарника из [готового архива](install.md#готовый-архив), например `/usr/local/bin/sourcecraft-mcp`:

```ini
[Unit]
Description=SourceCraft MCP server (HTTP)
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/sourcecraft-mcp serve --http-config /etc/sourcecraft-mcp/http.toml
DynamicUser=yes
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now sourcecraft-mcp
curl http://127.0.0.1:8765/health
```

Токенов в unit-файле и в файле настроек нет: их передают агенты.

### За reverse proxy с TLS

Чтобы агенты с других машин подключались к серверу, оставьте его на loopback и поставьте перед ним reverse proxy с TLS. Пример для nginx:

```nginx
server {
    listen 443 ssl;
    server_name mcp.example.com;
    # ssl_certificate и ssl_certificate_key — ваши сертификаты

    location /mcp {
        proxy_pass http://127.0.0.1:8765;
        proxy_set_header Host $host;
        proxy_http_version 1.1;
        proxy_buffering off;
        proxy_read_timeout 120s;
    }
}
```

В файле настроек сервера нужно `allowed_hosts = ["mcp.example.com"]`. Proxy не должен логировать заголовок `Authorization`.

## Подключение агентов

Каждому агенту — свой токен SourceCraft (Home → Access → Personal access tokens) с минимальными ролями. URL — эндпоинт `/mcp`, а не `/health`.

### Claude Code

```bash
claude mcp add --transport http sourcecraft http://127.0.0.1:8765/mcp \
  --header "Authorization: Bearer <токен>"
```

Токен сохраняется в конфигурации Claude Code (для `--scope project` — в `.mcp.json` проекта, не коммитьте его). Проверка: `claude mcp list` или `/mcp` в сессии.

### Codex

Codex берёт токен из переменной окружения. В `~/.codex/config.toml`:

```toml
[mcp_servers.sourcecraft]
url = "http://127.0.0.1:8765/mcp"
bearer_token_env_var = "SOURCECRAFT_TOKEN"
```

Переменная `SOURCECRAFT_TOKEN` должна быть задана в окружении, из которого запускается Codex. Этот вариант только для HTTP-режима: сам `sourcecraft-mcp` токен из окружения не читает, его отправляет Codex в заголовке.

### Другие клиенты

Укажите адрес `http://<хост>:8765/mcp` (транспорт Streamable HTTP) и заголовок `Authorization: Bearer <токен>`. Большинство клиентов принимают такую запись:

```json
{
  "mcpServers": {
    "sourcecraft": {
      "type": "http",
      "url": "http://127.0.0.1:8765/mcp",
      "headers": { "Authorization": "Bearer <токен>" }
    }
  }
}
```

Браузерным клиентам (например, MCP Inspector) нужен ещё их origin в файле настроек, например `allowed_origins = ["http://localhost:6274"]`.

## Проблемы

| Симптом | Причина |
| --- | --- |
| `401` и `WWW-Authenticate: Bearer` | Клиент не отправил заголовок `Authorization: Bearer <токен>` или отправил его в другом формате. |
| Инструмент вернул `SourceCraft API returned HTTP 401` | Токен отклонил SourceCraft: он истёк или отозван. Замените его в конфигурации клиента. |
| `403 Forbidden: Host header is not allowed` | Клиент или proxy обращается по имени, которого нет в списке: добавьте его в `allowed_hosts`. |
| `403 Forbidden: Origin header is not allowed` | Запрос из браузера: добавьте его origin в `allowed_origins`. |
| `413` | Тело запроса больше `max_request_bytes`. |
| `405` на `/mcp` | Запрос `GET` или `DELETE`: сервер без сессий принимает только `POST`. |
| Клиент пишет `Unexpected content type` | В конфигурации указан `/health` вместо `/mcp`. |
