# Tomika Korea — backend

Бэкенд на Rust для сайта Tomika Korea:

- список ожидания;
- аккаунты;
- подписки Stripe;
- админка;
- раздача статического лендинга.

Лендинг остаётся статикой (`static/tomika-korea-landing.html`) и отдаётся тем же сервером на `/`.

## Стек

| Задача | Библиотека |
| --- | --- |
| HTTP и среда выполнения | Axum 0.8, Tokio |
| База данных | SQLx 0.8 + PostgreSQL 16 (запросы через `query!` проверяются при компиляции) |
| Платежи | async-stripe 0.41 |
| Вход и сессии | axum-login 0.17, tower-sessions 0.14; сессии хранятся в PostgreSQL |
| Пароли | argon2 |
| Валидация | validator |
| Серверные страницы | askama 0.12 |
| Почта | lettre 0.11 (SMTP) |
| Конфигурация | figment (переменные окружения и необязательный `tomika.toml`) |
| Логи | tracing: в разработке обычный текст, в production — JSON |
| Ограничение запросов | tower_governor |

Минимальная версия Rust — 1.83. Проект собирается на 1.83 без предупреждений компилятора и clippy.

## Запуск одной командой

Нужен только Docker (на macOS и Windows — Docker Desktop). Rust ставить не нужно.

macOS / Linux:

```bash
./start.sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -File .\start.ps1
```

Скрипт:

1. создаёт `.env` со случайными `AUTH_SECRET` и паролем владельца;
2. собирает и запускает сервер вместе с PostgreSQL и MailHog;
3. добавляет тарифы и демо-данные;
4. выводит адрес, логин и пароль и открывает сайт.

Первая сборка занимает около 10 минут, следующие запуски — секунды.

| Команда | Что делает |
| --- | --- |
| `./start.sh stop` | Останавливает всё |
| `./start.sh reset` | Удаляет базу и `.env` |

## Быстрый старт (локально)

1. Поднимите вспомогательные сервисы: PostgreSQL 16 и MailHog (SMTP на 1025, веб-интерфейс http://localhost:8025).

   ```bash
   docker compose up -d postgres mailhog
   ```

2. Создайте файл с настройками. В `.env` обязательно заполните только `AUTH_SECRET` — 64 случайных символа, например вывод `openssl rand -hex 32`. Сервер и seed читают `.env` сами; переменные окружения имеют приоритет над файлом.

   ```bash
   cp .env.example .env
   ```

3. Примените миграции. Сервер тоже делает это сам при старте.

   ```bash
   cargo install sqlx-cli --no-default-features --features postgres,rustls
   ```

   ```bash
   sqlx migrate run
   ```

4. Создайте тарифы, владельца и демо-данные: 20 пользователей, подписки и 50 платежей на домене `demo.tomika.invalid`.

   ```bash
   cargo run --bin seed
   ```

5. Запустите сервер.

   ```bash
   cargo run
   ```

6. Перенаправьте события Stripe на локальный сервер. Stripe CLI выведет `whsec_…` — запишите его в `STRIPE_WEBHOOK_SECRET`.

   ```bash
   stripe listen --forward-to localhost:3000/api/stripe/webhook
   ```

Откройте http://localhost:3000, затем `/pricing`, `/login`, `/account`, `/admin`. Владелец по умолчанию — `owner@tomika.local`. Пароль задаётся в `SEED_OWNER_PASSWORD`; если переменная не задана, seed один раз выводит случайный пароль.

### Stripe

1. В Stripe создайте продукт Pro с двумя ценами в RUB (490 ₽ в месяц, 3 900 ₽ в год) и продукт Lifetime с разовой ценой 7 900 ₽.
2. Раскомментируйте строки Stripe в `.env`, укажите ключи и запишите идентификаторы цен в `STRIPE_PRICE_PRO_MONTHLY`, `STRIPE_PRICE_PRO_YEARLY` и `STRIPE_PRICE_LIFETIME`, затем снова выполните `cargo run --bin seed`. Seed запишет цены в таблицу `plans`.
3. Включите Customer Portal: Settings → Billing → Customer portal.
4. Для production добавьте webhook на `https://<домен>/api/stripe/webhook` со следующими событиями:
   - `checkout.session.completed`;
   - `customer.subscription.created`, `customer.subscription.updated`, `customer.subscription.deleted`;
   - `invoice.paid`, `invoice.payment_failed`.

Пока не задан `STRIPE_SECRET_KEY`, оплата, портал и синхронизация отвечают 503. На странице тарифов при этом показывается «Оплата скоро», а бесплатный тариф работает.

## Тесты

Интеграционные тесты используют `#[sqlx::test]`: каждый тест получает свою чистую базу с миграциями. Нужен доступный PostgreSQL.

```bash
DATABASE_URL=postgres://tomika:tomika@localhost:5432/tomika cargo test
```

| Файл | Что проверяет |
| --- | --- |
| `tests/waitlist.rs` | Запись в список ожидания и защита от дублей; 422 на неверный email; запрос с чужого `Origin` и отправка формы вместо JSON отклоняются |
| `tests/auth.rs` | Регистрация, вход и выход, argon2, флаги cookie; блокировка завершает сессию; права ADMIN и OWNER; правила смены ролей; CSRF в формах; защита от открытого перенаправления |
| `tests/stripe_webhook.rs` | Подпись: нет, подделана, устарела, тело изменено. Жизненный цикл подписки: checkout, смена тарифа, `invoice.paid` (повторная доставка не создаёт дубль), `payment_failed` → `past_due`, отмена. Покупка Lifetime; неизвестные события; проверка тарифа при оплате |
| `tests/pages.rs` | Страницы тарифов, админки, CSV, контент |
| Модульные тесты | Деньги в копейках, экранирование CSV, `next`, slug, конфиг, argon2 |

Проверка clippy:

```bash
cargo clippy --all-targets -- -D warnings
```

### Офлайн-сборка (без базы)

Метаданные запросов лежат в `.sqlx/`. Docker собирает проект с `SQLX_OFFLINE=true`. Если вы изменили SQL-запрос, обновите метаданные:

```bash
cargo sqlx prepare -- --all-targets
```

### Версии зависимостей

`Cargo.lock` закреплён на версиях, которые собираются на Rust 1.83. При обновлении зависимостей новым Cargo (1.84+) включите выбор совместимых версий:

```bash
CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update
```

## Docker

```bash
docker build -t tomika-backend .
```

```bash
docker run --env-file .env -p 3000:3000 tomika-backend
```

```bash
docker compose --profile app up --build
```

Образ многоступенчатый: сборка на `rust:1.83-slim`, запуск на `gcr.io/distroless/cc-debian12:nonroot`. Бинарник около 24 МБ, сервер готов отвечать примерно через 25 мс после запуска. Миграции встроены в бинарник. Seed в контейнере:

```bash
docker run --env-file .env tomika-backend --entrypoint /app/seed
```

## Деплой

1. **PostgreSQL 16.** Укажите `DATABASE_URL`. Схема `tower_sessions` для сессий создаётся автоматически.
2. **HTTPS через обратный прокси** (Caddy, nginx). Укажите `PUBLIC_URL=https://домен` и `COOKIE_SECURE=true` (по умолчанию). Сайт должен открываться ровно по адресу из `PUBLIC_URL`: запрос со страницы на другом адресе (например, `www.` вместо домена без него или `127.0.0.1` вместо `localhost`) защита от CSRF отклонит с кодом 403. Второй адрес перенаправляйте на основной на уровне прокси. `TRUST_PROXY=true` ставьте только если прокси ваш: тогда лимит запросов считается по `X-Forwarded-For`.
3. **Логи.** `LOG_FORMAT=json`. Каждый запрос получает `x-request-id`: он возвращается в ответе и попадает в журнал.
4. **Проверка работоспособности.** `GET /healthz` проверяет и сервер, и подключение к базе.

## Маршруты

| Путь | Что делает |
| --- | --- |
| `GET /` | Лендинг: `static/tomika-korea-landing.html` |
| `GET /static/*` | Статика: юридические страницы, ZIP расширения, CSS и JS серверных страниц |
| `POST /api/waitlist` | `{ email, source? }` → 201 `{ ok: true }`, 422 при неверном email |
| `POST /api/auth/register` | Регистрация, вход выполняется сразу |
| `POST /api/auth/login`, `POST /api/auth/logout` | Вход и выход |
| `GET /api/account` | Пользователь, подписка и платежи. Нужен вход |
| `POST /api/stripe/checkout` | `{ price_id, mode }`. JSON → `{ url }`; форма → 303 на Stripe |
| `POST /api/stripe/portal` | 303 на Stripe Billing Portal |
| `POST /api/stripe/webhook` | Сырое тело запроса, проверка подписи |
| `GET /pricing`, `/login`, `/register`, `/account` | Серверные страницы |
| `GET /admin`, `/admin/users`, `/admin/subscriptions`, `/admin/payments`, `/admin/payments.csv`, `/admin/content` | Админка (роль ADMIN или OWNER) |
| `POST /admin/users/{id}/role` | Смена роли, только OWNER |
| `POST /admin/users/{id}/block` | Блокировка пользователя |
| `POST /admin/subscriptions/sync` | Синхронизация подписок со Stripe |
| `GET /api/admin/{stats,users,subscriptions,payments}`, `POST /api/admin/users/{id}/{role,block}`, `POST /api/admin/subscriptions/sync` | То же для админки в JSON |
| `GET /api/content`, `/api/content/{slug}` | Опубликованные записи |
| `GET /healthz` | Проверка работоспособности |

## Безопасность

- **Пароли.** argon2id с параметрами по умолчанию. Хеш считается в отдельном потоке. Для несуществующего email проверяется фиктивный хеш, поэтому время ответа не выдаёт, есть ли такой пользователь.
- **Cookie сессии.** Зашифрована ключом из `AUTH_SECRET`; флаги `HttpOnly`, `Secure`, `SameSite=Lax`; срок 14 дней с последнего визита. При входе идентификатор сессии меняется. Заблокированный пользователь сразу теряет доступ.
- **CSRF:**
  - каждая HTML-форма содержит токен сессии;
  - запросы, меняющие данные, с чужого `Origin` или с `Sec-Fetch-Site: cross-site` отклоняются;
  - JSON-эндпоинты принимают только `application/json`.
- **Ограничение запросов.** Вход, регистрация и список ожидания: 10 запросов подряд, затем один раз в 3 секунды с одного IP. При превышении — 429 с заголовком `Retry-After`.
- **Webhook Stripe.** Подпись HMAC-SHA256 проверяет `Webhook::construct_event`; допустимое расхождение времени — 5 минут. Если подпись верна, а объект события новее моделей async-stripe 0.41, событие всё равно обрабатывается по сырому JSON. Обработка идемпотентна: повторная доставка не создаёт дублей.
- **Серверные страницы.** Строгий CSP без inline-скриптов и inline-стилей. Админка также отдаёт заголовки `X-Frame-Options: DENY` и `noindex`.
- **Деньги.** Суммы хранятся только в копейках (`BIGINT`). CSV защищён от выполнения формул в Excel.

## Чем реализация отличается от задания

- **Тарифы.** В `plans` четыре строки: Free, Pro за месяц, Pro за год и Lifetime. Pro продаётся по двум ценам, поэтому три тарифа хранятся в четырёх строках.
- **Скидка за год.** По заданию она 20%, но при ценах 490 ₽ в месяц и 3 900 ₽ в год фактическая скидка — 34%. Страница тарифов показывает скидку, рассчитанную по реальным ценам.
- **Возможности тарифов.** Всё, что расширение умеет сейчас, бесплатно. Платные функции, которых ещё нет (синхронизация, облачная резервная копия), помечены «скоро».
- **«Использование (кол-во карточек)» в аккаунте.** Сервер этих данных не знает: расширение по своим правилам конфиденциальности хранит карточки только в браузере. Аккаунт объясняет это вместо показа выдуманного числа.
- **Роли.** Хранятся в столбце `TEXT` с ограничением `CHECK`, а не в типе `ENUM` PostgreSQL. Ограничение в базе то же, но запросы `query!` не требуют аннотаций типов.
- **Даты.** Используется `time::OffsetDateTime`, а не `chrono`. Хранилищу сессий нужен `time`, и SQLx не может одновременно отдавать даты через оба крейта.
- **Askama.** Шаблоны собираются в `String` и отдаются как `Html`, потому что интеграция `askama_axum` для 0.12 поддерживает только axum 0.7.
- **График MRR.** Строится встроенным SVG, а не через Chart.js с CDN. Так он работает со строгим CSP.
- **MinIO.** Есть в `docker-compose.yml` под профилем `s3` и по умолчанию не запускается: бэкенд его пока не использует, а MinIO перестал публиковать образы на Docker Hub. Оставлен под будущие облачные резервные копии.
