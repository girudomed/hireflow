#!/usr/bin/env bash
# Создаёт .env со случайными паролями.  Использование:
#   ./ops/init-env.sh                      # локально, http://127.0.0.1:8090
#   ./ops/init-env.sh hr.example.ru        # сервер с доменом: HTTPS через Caddy
#   ./ops/init-env.sh --ip                 # сервер без домена: HTTP на :80 через Caddy
set -euo pipefail
cd "$(dirname "$0")/.."
[ -e .env ] && { echo ".env уже есть — не перезаписываю (удалите его вручную, если нужно создать заново)"; exit 1; }
rnd() { LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c "$1"; }
DOMAIN="${1:-}"
{
  echo "DB_PASSWORD=$(rnd 32)"
  echo "ADMIN_EMAIL=${ADMIN_EMAIL:-admin@hireflow.local}"
  echo "ADMIN_PASSWORD=$(rnd 16)"
  echo "TZ_OFFSET_HOURS=3"
  case "$DOMAIN" in
    "")   echo "COOKIE_SECURE=0" ;;
    --ip) echo "COOKIE_SECURE=0"; echo "COMPOSE_PROFILES=proxy" ;;
    *)    echo "COOKIE_SECURE=1"; echo "COMPOSE_PROFILES=proxy"; echo "DOMAIN=$DOMAIN" ;;
  esac
  echo "BACKUP_EVERY_HOURS=6"
  echo "BACKUP_KEEP_DAYS=30"
} > .env
chmod 600 .env
echo ".env создан. Логин и пароль администратора: смотрите ADMIN_EMAIL / ADMIN_PASSWORD в файле .env"
