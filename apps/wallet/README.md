# ADEL Wallet

Desktop light wallet for ADEL (Tauri 2 + a Rust core that reuses `adel-wallet`).

* Keys are derived from 24 recovery words (ML-DSA-65). Words and keys never leave the computer;
  on disk the words are encrypted with the user's password (Argon2id + AES-256-GCM).
* It does not download the chain: it asks a public node (`/api/wallet-rpc`) for balance, UTXOs and
  history, signs locally and submits the signed transaction.
* Testnet only for now (`tadel1…` addresses).

## Develop

```
cd apps/wallet/src-tauri
cargo test            # logic + RPC URL checks
cargo tauri dev       # run the app (needs: cargo install tauri-cli --version "^2")
cargo tauri build     # installers in target/release/bundle
```

`ADEL_WALLET_DIR` moves the wallet files (portable use). The node address can be changed in Settings.

The UI is plain HTML/CSS/JS in `ui/` (no bundler). Texts live in `ui/i18n.js`.
