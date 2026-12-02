#!/usr/bin/env bash
# /opt/hireflow/hf <prod|demo> <docker compose args...>   например:  hf prod ps ;  hf demo logs -f app
set -euo pipefail
cd /opt/hireflow
stack="${1:?prod|demo}"; shift
case "$stack" in
  prod) proj=hireflow ;;
  demo) proj=hireflow-demo ;;
  *) echo "prod|demo"; exit 1 ;;
esac
exec docker compose -p "$proj" --project-directory /opt/hireflow/src \
  -f /opt/hireflow/src/docker-compose.yml -f /opt/hireflow/src/ops/vps/compose.vps.yml \
  --env-file "/opt/hireflow/env/$stack.env" "$@"
