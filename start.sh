#!/usr/bin/env bash
# Tomika Korea — запуск одной командой (macOS / Linux). Нужен только Docker.
#   ./start.sh          поднять всё и открыть сайт
#   ./start.sh stop     остановить
#   ./start.sh reset    остановить и удалить базу (все данные)
set -euo pipefail
cd "$(dirname "$0")"

COMPOSE="docker compose --profile app"
URL="http://localhost:3000"

case "${1:-}" in
  stop)  $COMPOSE down; exit 0 ;;
  reset) $COMPOSE down -v; rm -f .env; echo "База и .env удалены."; exit 0 ;;
esac

if ! command -v docker >/dev/null 2>&1; then
  echo "Нужен Docker: https://docs.docker.com/get-docker/ (на macOS и Windows — Docker Desktop)." >&2; exit 1
fi
if ! docker info >/dev/null 2>&1; then
  echo "Docker установлен, но не запущен. Запустите Docker Desktop и повторите." >&2; exit 1
fi

random_hex() { od -An -tx1 -N"$1" /dev/urandom | tr -d ' \n'; }

if [ ! -f .env ]; then
  cp .env.example .env
  secret=$(random_hex 32)
  password=$(random_hex 8)
  # Portable in-place edit (GNU and BSD sed differ).
  awk -v s="$secret" -v p="$password" '
    /^AUTH_SECRET=/ { print "AUTH_SECRET=" s; next }
    /^SEED_OWNER_PASSWORD=/ { print "SEED_OWNER_PASSWORD=" p; next }
    { print }' .env > .env.tmp && mv .env.tmp .env
  echo "Создан .env с новым AUTH_SECRET и паролем владельца."
fi

echo "Сборка и запуск (первый раз — около 10 минут)…"
$COMPOSE up -d --build

echo -n "Жду сервер"
for _ in $(seq 1 120); do
  if curl -fs "$URL/healthz" >/dev/null 2>&1; then echo " — готов."; break; fi
  echo -n "."; sleep 2
done
curl -fs "$URL/healthz" >/dev/null 2>&1 || { echo; echo "Сервер не ответил. Логи: docker compose logs app" >&2; exit 1; }

echo "Тарифы, владелец и демо-данные…"
$COMPOSE run --rm --entrypoint /app/seed app

owner_email=$(grep -E '^SEED_OWNER_EMAIL=' .env | cut -d= -f2-)
owner_password=$(grep -E '^SEED_OWNER_PASSWORD=' .env | cut -d= -f2-)
cat <<MSG

Готово.
  Сайт:     $URL
  Тарифы:   $URL/pricing
  Админка:  $URL/admin
  Вход:     ${owner_email:-owner@tomika.local} / ${owner_password:-(см. вывод выше)}
  Письма:   http://localhost:8025
Остановить: ./start.sh stop
MSG

if command -v open >/dev/null 2>&1; then open "$URL" >/dev/null 2>&1 || true
elif command -v xdg-open >/dev/null 2>&1; then xdg-open "$URL" >/dev/null 2>&1 || true; fi
