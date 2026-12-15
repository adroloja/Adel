#!/usr/bin/env bash
# Run ON THE VPS with sudo, from ~/deploy/adel:
#   sudo bash install_nginx_wallet.sh adel-wallet-rpc.conf
# Adds POST /api/wallet-rpc to crypto.adeltechnology.com. Backs up the site file,
# validates the whole nginx config and restores the backup on any failure.
set -euo pipefail
SNIP_SRC="${1:?usage: sudo bash $0 /path/to/adel-wallet-rpc.conf}"
SITE=/etc/nginx/sites-available/crypto.adeltechnology.com
SNIP=/etc/nginx/snippets/adel-wallet-rpc.conf
BAK="$SITE.bak-$(date +%Y%m%d%H%M%S)"

[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
[ -f "$SITE" ] || { echo "missing $SITE (run setup_crypto_site.sh first)" >&2; exit 1; }
echo "1/4 current config must be valid"; nginx -t
if grep -qF 'snippets/adel-wallet-rpc.conf' "$SITE"; then
  echo "already included; refreshing the snippet only"
  install -m 644 "$SNIP_SRC" "$SNIP"; nginx -t && systemctl reload nginx; exit 0
fi
[ "$(grep -c 'include snippets/adel-status.conf;' "$SITE")" = 1 ] || { echo "anchor line not found exactly once" >&2; exit 1; }
echo "2/4 backup -> $BAK"; cp -p "$SITE" "$BAK"
install -m 644 "$SNIP_SRC" "$SNIP"
awk '{ print } /include snippets\/adel-status.conf;/ { print "    include snippets/adel-wallet-rpc.conf;" }' "$BAK" > "$SITE"
echo "3/4 validating"
if ! nginx -t; then echo "nginx -t FAILED: restoring" >&2; cp -p "$BAK" "$SITE"; rm -f "$SNIP"; nginx -t; exit 1; fi
systemctl reload nginx; sleep 1
echo "4/4 check"
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getchaininfo","params":[]}' https://crypto.adeltechnology.com/api/wallet-rpc || true)
echo "POST /api/wallet-rpc -> $code"
if [ "$code" != 200 ]; then echo "unexpected: restoring" >&2; cp -p "$BAK" "$SITE"; rm -f "$SNIP"; nginx -t && systemctl reload nginx; exit 1; fi
echo "ok. Rollback: sudo cp -p $BAK $SITE && sudo rm $SNIP && sudo systemctl reload nginx"
