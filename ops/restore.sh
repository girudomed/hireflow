#!/usr/bin/env bash
# Восстановление БД из бэкапа:  ./ops/restore.sh backups/db-20261125-120000.dump
# Файлы кандидатов:  docker compose run --rm -v "$PWD/backups:/b" --entrypoint sh app -c 'tar xzf /b/files-XXXX.tgz -C /data/uploads'
set -euo pipefail
cd "$(dirname "$0")/.."
f="${1:?укажите файл бэкапа .dump}"
read -r -p "Текущая БД будет ПЕРЕЗАПИСАНА из $f. Продолжить? [yes/N] " a
[ "$a" = yes ] || exit 1
docker compose stop app
docker compose exec -T db sh -c 'dropdb -U hireflow --if-exists hireflow && createdb -U hireflow hireflow'
docker compose exec -T db pg_restore -U hireflow -d hireflow --no-owner < "$f"
docker compose start app
echo "Готово"
