#!/usr/bin/env bash
# Daily recce-site Postgres backup with restore validation and 14-day retention.
set -euo pipefail
DIR="${RECCE_BACKUP_DIR:-/home/alvaro/services/recce-site/backups}"
DB="${RECCE_BACKUP_DB:-recce}"
RETENTION_DAYS="${RECCE_BACKUP_RETENTION_DAYS:-14}"
mkdir -p "$DIR"
chmod 700 "$DIR"
ts="$(date -u +%Y%m%dT%H%M%SZ)"
tmp="$DIR/.recce-$ts.dump.tmp"
out="$DIR/recce-$ts.dump"
umask 077
pg_dump --format=custom --compress=9 --dbname="$DB" --file="$tmp"
# Validate archive table of contents before publishing it.
pg_restore --list "$tmp" >/dev/null
mv "$tmp" "$out"
chmod 600 "$out"
find "$DIR" -type f -name 'recce-*.dump' -mtime +"$RETENTION_DAYS" -delete
echo "backup ok: $out ($(stat -c %s "$out") bytes)"
