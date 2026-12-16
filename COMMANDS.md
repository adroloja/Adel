# Adel (ADL) — Guía de comandos

## Puertos por defecto

| Servicio | Puerto |
|----------|--------|
| P2P      | `0.0.0.0:30333` |
| RPC/API  | `127.0.0.1:8332` |

---

## Nodo

### Iniciar nodo (solo, sin minar)
```bash
./adl start --db-path ./data/chaindb
```

### Iniciar nodo conectado a peers
```bash
./adl start \
  --db-path ./data/chaindb \
  --peer /ip4/1.2.3.4/tcp/30333/p2p/12D3Koo...
```

### Iniciar nodo minando
```bash
./adl start \
  --db-path ./data/chaindb \
  --mine \
  --mine-threads 4 \
  --coinbase-address <TU_DIRECCION>
```
> `--mine-threads 0` usa todos los núcleos disponibles.

### Ver estado del nodo (mientras corre)
```bash
./adl status
# o si el RPC está en otro host:
./adl status --rpc-url http://IP:8332
```

### Parar el nodo
```bash
./adl stop --db-path ./data/chaindb
```

---

## Configuración via TOML (recomendado)

Crea `node.toml` junto a la carpeta `data/`:

```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = [
  "/ip4/1.2.3.4/tcp/30333/p2p/12D3Koo...",
]
max_peers = 128

[storage]
db_path = "./data/chaindb"

[mining]
enabled          = true
threads          = 0          # 0 = todos los núcleos
coinbase_address = "TU_DIRECCION_ADL"

[rpc]
listen_addr = "127.0.0.1:8332"
```

Luego simplemente:
```bash
./adl start
```

---

## Wallet

### Crear nueva wallet
```bash
./adl wallet new mi_wallet --data-dir ./data/wallet
```
Guarda las **24 palabras** y la contraseña. Sin ellas no hay recuperación posible.

### Listar direcciones
```bash
./adl wallet list --data-dir ./data/wallet
```

### Consultar saldo
```bash
./adl wallet balance <DIRECCION_O_HASH> --rpc-url http://127.0.0.1:8332
```
> Acepta dirección `adel1…`/`tadel1…` o hash hex de 40 caracteres.

### Enviar ADL
```bash
./adl wallet send \
  --to <DIRECCION_DESTINO> \
  --amount 10.5 \
  --fee 0.0001 \
  --from-label mi_wallet \
  --data-dir ./data/wallet \
  --rpc-url http://127.0.0.1:8332
```

### Ver historial de transacciones
```bash
./adl wallet history <DIRECCION> \
  --limit 50 \
  --rpc-url http://127.0.0.1:8332
```

### Restaurar wallet (necesitas wallet.dat + seed)
```bash
./adel wallet --data-dir ./data/wallet restore
# Pide las 24 palabras y la contraseña; no las pases como argumento
```

---

## Mantenimiento

### Ver info del bloque génesis
```bash
./adl genesis
```

---

## Conversión de unidades

| ADL | Satoshis |
|-----|----------|
| 1 ADL | 100 000 000 sat |
| 0.0001 ADL | 10 000 sat (fee típico) |

---

## RPC directo (curl)

### Estado de la cadena
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"getchaininfo","params":[]}'
```

### Saldo de una dirección
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"getaddressbalance","params":["<HASH_HEX_40>"]}'
```

### Info del mempool
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"getmempoolinfo","params":[]}'
```
