#!/usr/bin/env bash
# Run ON THE VPS with sudo:  sudo bash install_nginx_status.sh /path/to/adel-status.conf
# Adds the /api/adel/status proxy to the adeltechnology.com HTTPS server.
# Backs up the site file, validates the WHOLE nginx config with `nginx -t`, and
# restores the backup if anything fails. Reloads (never restarts) nginx.
set -euo pipefail
SNIP_SRC="${1:?usage: sudo bash $0 /path/to/adel-status.conf}"
SITE=/etc/nginx/sites-available/adeltechnology.com
SNIP=/etc/nginx/snippets/adel-status.conf
BAK="$SITE.bak-$(date +%Y%m%d%H%M%S)"

[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
[ -f "$SITE" ] || { echo "missing $SITE" >&2; exit 1; }

echo "1/5 checking the current config is valid before touching it"
nginx -t

if grep -qF 'snippets/adel-status.conf' "$SITE"; then
  echo "already installed in $SITE; refreshing the snippet only"
  install -m 644 "$SNIP_SRC" "$SNIP"
  nginx -t && systemctl reload nginx && echo done
  exit 0
fi
[ "$(grep -c '# ── BACKEND' "$SITE")" = 1 ] || { echo "marker '# ── BACKEND' not found exactly once" >&2; exit 1; }

echo "2/5 backup -> $BAK"
cp -p "$SITE" "$BAK"
echo "3/5 installing snippet and include"
install -m 644 "$SNIP_SRC" "$SNIP"
awk '/# ── BACKEND/ { print "    include snippets/adel-status.conf;"; print "" } { print }' "$BAK" > "$SITE"

echo "4/5 validating"
if ! nginx -t; then
  echo "nginx -t FAILED: restoring backup" >&2
  cp -p "$BAK" "$SITE"; rm -f "$SNIP"; nginx -t
  exit 1
fi
echo "5/5 reload"
systemctl reload nginx
sleep 1
code=$(curl -s -o /dev/null -w '%{http_code}' https://adeltechnology.com/api/adel/status || true)
echo "GET https://adeltechnology.com/api/adel/status -> $code"
if [ "$code" != 200 ]; then
  echo "unexpected answer: restoring backup" >&2
  cp -p "$BAK" "$SITE"; rm -f "$SNIP"; nginx -t && systemctl reload nginx
  exit 1
fi
echo "ok. Rollback any time: sudo cp -p $BAK $SITE && sudo rm $SNIP && sudo systemctl reload nginx"
