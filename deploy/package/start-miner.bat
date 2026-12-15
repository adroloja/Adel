@echo off
cd /d "%~dp0"
if "%~1"=="" (
  echo usage: start-miner.bat your-tadel1-address
  exit /b 1
)
if "%MINER_THREADS%"=="" set MINER_THREADS=0
adel.exe start --testnet --config node.toml --mine --mine-threads %MINER_THREADS% --coinbase-address %1
