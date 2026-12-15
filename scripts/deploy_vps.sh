#!/usr/bin/env bash
# Build the ADEL image on this machine and run it on the VPS with Docker Compose.
#
#   scripts/deploy_vps.sh                 build + ship + start the node
#   scripts/deploy_vps.sh --with-pool     also start the mining pool
#   scripts/deploy_vps.sh --with-faucet   also start the faucet
#   scripts/deploy_vps.sh --no-build      ship/start the image already built locally (same TAG)
#   scripts/deploy_vps.sh --rollback      go back to the previous image tag
#   scripts/deploy_vps.sh --status        show the remote state and exit
#   scripts/deploy_vps.sh --dry-run       run the checks, change nothing
#
# Environment: HOST (ssh alias, default mivps), REMOTE_DIR (default ~/deploy/adel).
#
# Safe by design: it only touches the "adel" compose project, never stops other
# containers, never overwrites an existing node.toml / RPC token, and the VPS never compiles.
set -euo pipefail

HOST="${HOST:-mivps}"
REMOTE_DIR="${REMOTE_DIR:-deploy/adel}"      # relative to the remote home
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TAG="$(git -C "$ROOT" rev-parse --short HEAD)"
BUILD=1; DRY=0; ROLLBACK=0; STATUS=0; PROFILES=()

for a in "$@"; do
  case "$a" in
    --with-pool)   PROFILES+=(--profile pool) ;;
    --with-faucet) PROFILES+=(--profile faucet) ;;
    --no-build)    BUILD=0 ;;
    --dry-run)     DRY=1 ;;
    --rollback)    ROLLBACK=1 ;;
    --status)      STATUS=1 ;;
    -h|--help)     sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "unknown option: $a" >&2; exit 2 ;;
  esac
done

say()  { printf '\033[1;33m==>\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31mERROR:\033[0m %s\n' "$*" >&2; exit 1; }
rsh()  { ssh -o BatchMode=yes -o ConnectTimeout=15 "$HOST" "$@"; }

# ── Preflight ────────────────────────────────────────────────────────────────
say "checking $HOST"
rsh true || die "cannot ssh to $HOST"
rsh 'docker version >/dev/null 2>&1' || die "docker is not usable by this user on $HOST"
rsh 'docker compose version >/dev/null 2>&1' || die "docker compose is missing on $HOST"
AVAIL_MB=$(rsh "awk '/MemAvailable/ {print int(\$2/1024)}' /proc/meminfo")
DISK_GB=$(rsh "df -BG --output=avail / | tail -1 | tr -dc 0-9")
echo "    remote: ${AVAIL_MB} MiB RAM available, ${DISK_GB} GiB disk free"
[ "$AVAIL_MB" -ge 1500 ] || die "less than 1500 MiB of RAM available on $HOST: refusing to start the node"
[ "$DISK_GB" -ge 10 ]   || die "less than 10 GiB of disk free on $HOST"

if [ "$STATUS" = 1 ]; then
  rsh "cd $REMOTE_DIR 2>/dev/null && docker compose ps && cat .env | grep -v TOKEN" || echo "(not deployed yet)"
  exit 0
fi

if [ "$ROLLBACK" = 1 ]; then
  say "rolling back"
  rsh "cd $REMOTE_DIR && . ./.env && [ -n \"\${PREV_TAG:-}\" ] || { echo 'no previous tag recorded'; exit 1; }
       docker image inspect adel:\$PREV_TAG >/dev/null
       sed -i \"s/^ADEL_TAG=.*/ADEL_TAG=\$PREV_TAG/; s/^PREV_TAG=.*/PREV_TAG=\$ADEL_TAG/\" .env
       docker compose up -d node && docker compose ps"
  exit 0
fi

# P2P port must be free unless our own node already owns it.
rsh "ss -tln | grep -q ':30333 ' && ! docker ps --format '{{.Names}}' | grep -qx adel-node && exit 1 || exit 0" \
  || die "port 30333 is used by something that is not adel-node"

# ── Build (locally) ──────────────────────────────────────────────────────────
if [ "$BUILD" = 1 ]; then
  docker info >/dev/null 2>&1 || die "the local Docker engine is not running (start Docker Desktop)"
  [ -z "$(git -C "$ROOT" status --porcelain -- crates tools deploy Cargo.toml Cargo.lock)" ] \
    || echo "    note: uncommitted changes are built into the image but not reflected in tag $TAG"
  say "building adel:$TAG (this takes a while: RocksDB and RandomX)"
  [ "$DRY" = 1 ] || docker build -f "$ROOT/deploy/Dockerfile" -t "adel:$TAG" -t adel:latest "$ROOT"
else
  docker image inspect "adel:$TAG" >/dev/null 2>&1 || die "adel:$TAG is not built locally; drop --no-build"
fi

if [ "$DRY" = 1 ]; then say "dry run: stopping before any change on $HOST"; exit 0; fi

# ── Ship the image ───────────────────────────────────────────────────────────
say "sending adel:$TAG to $HOST"
docker save "adel:$TAG" | gzip | rsh 'gunzip | docker load'

# ── Remote directory, config and secrets (created once, never overwritten) ────
say "preparing $REMOTE_DIR"
rsh "mkdir -p $REMOTE_DIR && chmod 700 $REMOTE_DIR"
scp -q "$ROOT/deploy/docker-compose.yml" "$HOST:$REMOTE_DIR/docker-compose.yml"
rsh "cd $REMOTE_DIR
  if [ ! -f .env ]; then
    umask 077
    printf 'ADEL_TAG=%s\nPREV_TAG=\nADEL_RPC_TOKEN=%s\n' '$TAG' \"\$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')\" > .env
    echo '    created .env with a fresh RPC token'
  fi
  if [ ! -f node.toml ]; then
    . ./.env
    umask 077
    cat > node.toml <<TOML
[network]
listen_addr     = \"0.0.0.0:30333\"
bootstrap_peers = []
max_peers       = 64

[storage]
db_path = \"/data/chaindb\"

[mining]
enabled          = false
threads          = 0
coinbase_address = \"\"

[rpc]
enabled     = true
listen_addr = \"0.0.0.0:8332\"
auth_token  = \"\$ADEL_RPC_TOKEN\"
TOML
    # The container runs as another uid; the 700 directory is what keeps this private.
    chmod 644 node.toml
    echo '    created node.toml'
  fi
  . ./.env
  [ \"\$ADEL_TAG\" = '$TAG' ] || sed -i \"s/^PREV_TAG=.*/PREV_TAG=\$ADEL_TAG/; s/^ADEL_TAG=.*/ADEL_TAG=$TAG/\" .env"

# ── Start ────────────────────────────────────────────────────────────────────
say "starting"
rsh "cd $REMOTE_DIR && docker compose ${PROFILES[*]:-} up -d"

say "waiting for the node to answer"
for i in $(seq 1 30); do
  H=$(rsh "cd $REMOTE_DIR && . ./.env && curl -s -m 5 -H \"Authorization: Bearer \$ADEL_RPC_TOKEN\" -H 'content-type: application/json' \
      -d '{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"getblockcount\",\"params\":[]}' http://127.0.0.1:8332/" 2>/dev/null || true)
  case "$H" in *result*) echo "    node is up: $H"; break ;; esac
  sleep 4
done
case "${H:-}" in *result*) ;; *) rsh "docker logs --tail 30 adel-node"; die "the node did not answer in time" ;; esac

rsh "cd $REMOTE_DIR && docker compose ps"
echo
echo "Peer address for other nodes:"
rsh "docker logs adel-node 2>&1 | grep -o 'peer_id[^ ]*' | tail -1" || true
echo "  /ip4/<VPS public IP>/tcp/30333/p2p/<peer_id above, without 'peer_id=' >"
echo "RPC (host-local): ssh -L 8332:127.0.0.1:8332 $HOST   then use the token in $REMOTE_DIR/.env"
