#!/bin/sh
# Bind mounts keep the ownership they have on the host, often root, so the
# data directory may not be writable for the app user. Started as root, this
# hands the directory over to that user and then drops privileges. Started as
# any other user (`--user`), it changes nothing.
set -eu

APP_USER=nachtwache
VAR_DIR="${NACHTWACHE_VAR_DIR:-/app/var}"

if [ "$(id -u)" = "0" ]; then
    mkdir -p "$VAR_DIR"
    # Only what does not belong to the app user yet: cheap on every later start.
    find "$VAR_DIR" ! -user "$APP_USER" -exec chown "$APP_USER:$APP_USER" {} +
    exec setpriv --reuid="$APP_USER" --regid="$APP_USER" --init-groups "$@"
fi

exec "$@"
