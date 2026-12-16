ADEL testnet miner
==================

ADEL is a post-quantum, CPU-mined (RandomX) cryptocurrency. This is the TESTNET:
coins have no value. Mining rewards are paid to your address after 20 blocks.

1. Create a wallet (it shows 24 recovery words: write them down, offline)

     Windows:      adel.exe wallet --data-dir wallet new mywallet --testnet
     Linux/macOS:  ./adel wallet --data-dir wallet new mywallet --testnet

   Copy the address it prints (it starts with "tadel1...").

2. Start mining

     Windows:      start-miner.bat tadel1yourAddress
     Linux/macOS:  ./start-miner.sh tadel1yourAddress

   It connects to the testnet bootstrap node by itself, downloads the chain and
   starts mining with all your CPU cores. Stop it with Ctrl+C.
   Use MINER_THREADS=4 (environment variable) to limit the cores.

Notes
 - Mining uses about 2.5 GB of memory (RandomX fast mode). With less than 3 GB
   free it switches to light mode by itself, about 6 times slower.
 - Coming from 0.4.0 or earlier? The testnet was restarted in 0.5.0: delete the
   "data" folder. Your wallet folder stays valid; the old test coins are gone.
 - Chain data is stored in the "data" folder next to the program.
 - Keep your wallet files and recovery words safe; nobody can restore them.
 - Verify the download: compare it with SHA256SUMS.txt from the release page.
 - macOS may ask you to allow the program (System Settings > Privacy & Security),
   because the binary is not signed. Windows SmartScreen may warn for the same reason.

Source and docs: https://github.com/adroloja/Adel
