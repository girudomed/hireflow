#!/usr/bin/env python3
"""Собирает один SQL-файл для psql: временная таблица с JSON + ops/import/load_doctors.sql в транзакции.
Использование: make_load.py doctors.json > load.sql ; psql < load.sql   (load.sql содержит персональные данные — не коммитить)"""
import json, os, sys
data = open(sys.argv[1], encoding="utf-8").read()
assert "$j$" not in data
json.loads(data)
body = open(os.path.join(os.path.dirname(__file__), "load_doctors.sql"), encoding="utf-8").read()
print("BEGIN;\nCREATE TEMP TABLE imp (arr jsonb);\nINSERT INTO imp VALUES ($j$" + data + "$j$::jsonb);\n" + body + "\nCOMMIT;")
