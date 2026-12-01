#!/bin/sh
# Периодический бэкап: БД (pg_dump -Fc) + файлы кандидатов (tar.gz). Ротация по дням.
set -u
mkdir -p /backups
while true; do
  ts=$(date +%Y%m%d-%H%M%S)
  if pg_dump -Fc -f "/backups/db-$ts.dump.tmp"; then
    mv "/backups/db-$ts.dump.tmp" "/backups/db-$ts.dump"
    echo "[backup] db-$ts.dump ok"
  else
    rm -f "/backups/db-$ts.dump.tmp"; echo "[backup] ОШИБКА pg_dump"
  fi
  if tar czf "/backups/files-$ts.tgz" -C /uploads . 2>/dev/null; then echo "[backup] files-$ts.tgz ok"; fi
  find /backups -type f \( -name 'db-*.dump' -o -name 'files-*.tgz' \) -mtime +"${BACKUP_KEEP_DAYS:-30}" -delete
  sleep $(( ${BACKUP_EVERY_HOURS:-6} * 3600 ))
done
