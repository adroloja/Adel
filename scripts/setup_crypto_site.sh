#!/usr/bin/env bash
# Run ON THE VPS with sudo, from ~/deploy/adel:
#   sudo bash setup_crypto_site.sh
# Creates crypto.adeltechnology.com (ADEL web + public node status) without touching
# adeltechnology.com's own content. Every nginx change is validated with `nginx -t`
# and undone if it fails. Reloads, never restarts.
set -euo pipefail
DOMAIN=crypto.adeltechnology.com
ROOT=/var/www/html/adel-crypto
SITE=/etc/nginx/sites-available/$DOMAIN
LINK=/etc/nginx/sites-enabled/$DOMAIN
MAIN=/etc/nginx/sites-available/adeltechnology.com
SNIP=/etc/nginx/snippets/adel-status.conf
HERE="$(cd "$(dirname "$0")" && pwd)"

[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
[ -f "$HERE/front/index.html" ] || { echo "missing $HERE/front (the built web)" >&2; exit 1; }
[ -f "$SNIP" ] || install -m 644 "$HERE/adel-status.conf" "$SNIP"
[ ! -e "$SITE" ] || { echo "$SITE already exists: refusing to overwrite" >&2; exit 1; }

undo() { echo "FAILED: undoing" >&2; rm -f "$LINK" "$SITE"; nginx -t && systemctl reload nginx; }

echo "1/6 current nginx config must be valid"; nginx -t
echo "2/6 web files -> $ROOT"
mkdir -p "$ROOT"; cp -a "$HERE/front/." "$ROOT/"; chown -R root:root "$ROOT"
echo "3/6 plain-HTTP server block (certbot adds HTTPS next)"
cat > "$SITE" <<NGINX
server {
    listen 80;
    server_name $DOMAIN;

    root $ROOT;
    index index.html;

    include snippets/adel-status.conf;

    location / {
        try_files \$uri \$uri/ /index.html;
    }

    location = /index.html { add_header Cache-Control "no-cache"; }
    location ~* \.(js|css|woff2?|png|webp|svg|ico)\$ { add_header Cache-Control "public, max-age=31536000, immutable"; }
}
NGINX
ln -s "$SITE" "$LINK"
nginx -t || { undo; exit 1; }
systemctl reload nginx

echo "4/6 certificate (certbot)"
if ! certbot --nginx -d "$DOMAIN" --non-interactive --agree-tos --redirect; then undo; exit 1; fi
nginx -t || { echo "nginx -t failed after certbot" >&2; exit 1; }
systemctl reload nginx

echo "5/6 moving the status proxy off adeltechnology.com"
if grep -q 'snippets/adel-status.conf' "$MAIN"; then
  cp -p "$MAIN" "$MAIN.bak-crypto-$(date +%Y%m%d%H%M%S)"
  sed -i '/snippets\/adel-status.conf/d' "$MAIN"
  nginx -t && systemctl reload nginx
fi

echo "6/6 checks"
curl -s -o /dev/null -w "https://$DOMAIN/            -> %{http_code}\n" "https://$DOMAIN/"
curl -s -o /dev/null -w "https://$DOMAIN/api/adel/status -> %{http_code}\n" "https://$DOMAIN/api/adel/status"
curl -s -o /dev/null -w "http://$DOMAIN/ (must redirect) -> %{http_code}\n" "http://$DOMAIN/"
curl -s -o /dev/null -w "https://adeltechnology.com/ -> %{http_code}\n" https://adeltechnology.com/
echo "ok. Remove everything: sudo rm $LINK $SITE && sudo rm -r $ROOT && sudo certbot delete --cert-name $DOMAIN && sudo systemctl reload nginx"
