#!/usr/bin/env python3
"""Watch a node's public status and report signs of an attack or an outage.

    python scripts/monitor.py                      # one check; exit code 1 on alerts
    python scripts/monitor.py --watch 60           # keep checking every 60 s
    python scripts/monitor.py --url http://127.0.0.1:8332/status

For cron: it prints nothing when all is well.
"""
import argparse
import json
import sys
import time
import urllib.request

DEEP_REORG = 3          # replaced blocks
STALL_SECS = 15 * 60    # 30 expected blocks
HASHRATE_JUMP = 3       # times the previous reading


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "adel-monitor"})
    with urllib.request.urlopen(request, timeout=15) as response:
        return json.load(response)


def alerts(status, previous, now):
    found = []
    depth = status.get("max_reorg_depth", 0)
    if depth >= DEEP_REORG and depth > (previous or {}).get("max_reorg_depth", 0):
        found.append(f"reorganisation of {depth} blocks: possible majority attack")
    last = status.get("last_block") or {}
    age = now - last.get("timestamp_ms", 0) / 1000
    if last and age > STALL_SECS:
        found.append(f"no block for {int(age // 60)} minutes (height {status['height']})")
    before, after = (previous or {}).get("network_hashps"), status.get("network_hashps")
    if before and after and max(before, after) > HASHRATE_JUMP * min(before, after):
        found.append(f"hashrate went from {before} to {after} H/s")
    if status.get("peers") == 0:
        found.append("the node has no peers")
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", default="https://crypto.adeltechnology.com/api/adel/status")
    parser.add_argument("--watch", type=int, default=0, help="seconds between checks")
    args = parser.parse_args()

    previous = None
    while True:
        try:
            status = fetch(args.url)
            found = alerts(status, previous, time.time())
            previous = status
        except (OSError, ValueError) as error:
            found = [f"status unreachable: {error}"]
        for message in found:
            print(f"[{time.strftime('%Y-%m-%d %H:%M:%S')}] ALERT {message}", flush=True)
        if not args.watch:
            return 1 if found else 0
        time.sleep(args.watch)


if __name__ == "__main__":
    sys.exit(main())
