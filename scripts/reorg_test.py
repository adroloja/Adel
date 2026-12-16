#!/usr/bin/env python3
"""Network reorg test: real nodes mining with RandomX, partitioned and rejoined.

    cargo build --release -p adel-node
    python scripts/reorg_test.py            # takes 15-30 minutes

1. A and B mine apart from genesis; B gets ahead; A rejoins by dialling B.
2. They mine apart again from the common tip; A gets ahead and dials B, which
   keeps running and learns of the other branch from the next block it mines.
3. A fresh node C syncs from scratch.

After each step every node must agree on the tip, and the coins of the abandoned
branch must be gone: a balance is exactly (blocks on the winning chain) x reward.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "adel.exe" if os.name == "nt" else "adel")
REWARD = 431_253_168
# Testnet addresses of throwaway keys, one per miner, to tell the branches apart.
MINERS = {
    "A": ("tadel1du3pgs3zac9k87k8aw5a2u6e200v296ysgu2mr79xy82u7", "22144222ee0b63fac7eba9d5735953dec5174482"),
    "B": ("tadel1d79d9qaj2k7w7tvwvs8pvu79qe2z452dp5ryzj47d7wmmw", "8ad283b255bcef2d8e640e1673c506542ad14d0d"),
}


class Node:
    def __init__(self, work, name, index):
        self.name = name
        self.dir = os.path.join(work, name)
        os.makedirs(self.dir, exist_ok=True)
        self.log = os.path.join(self.dir, "node.log")
        self.rpc = 18400 + index
        self.p2p = 30400 + index
        self.proc = None
        self.peer_id = None

    def start(self, mine=False, peer=None):
        args = [BIN, "--testnet", "start", "--no-seeds",
                "--db-path", os.path.join(self.dir, "db"),
                "--rpc-addr", f"127.0.0.1:{self.rpc}",
                "--listen-addr", f"127.0.0.1:{self.p2p}"]
        if mine:
            args += ["--mine", "--light-mining", "--mine-threads", str(max(1, (os.cpu_count() or 2) // 3)),
                     "--coinbase-address", MINERS[self.name][0]]
        if peer:
            args += ["--peer", f"/ip4/127.0.0.1/tcp/{peer.p2p}/p2p/{peer.peer_id}"]
        out = open(self.log, "a", encoding="utf-8")
        self.proc = subprocess.Popen(args, stdout=out, stderr=out, cwd=self.dir)
        wait(lambda: self.try_call("getblockcount") is not None, 120, f"{self.name} RPC")
        text = open(self.log, encoding="utf-8", errors="replace").read()
        text = re.sub(r"\x1b\[[0-9;]*m", "", text)
        self.peer_id = re.findall(r"peer_id\W+(12D3Koo\w+)", text)[-1]

    def stop(self):
        # A hard kill on purpose: the database has to survive it.
        if self.proc:
            self.proc.kill()
            self.proc.wait()
            self.proc = None

    def call(self, method, *params):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": list(params)})
        request = urllib.request.Request(f"http://127.0.0.1:{self.rpc}/", body.encode(),
                                         {"content-type": "application/json"})
        with urllib.request.urlopen(request, timeout=10) as response:
            reply = json.load(response)
        if reply.get("error"):
            raise RuntimeError(f"{method}: {reply['error']}")
        return reply["result"]

    def try_call(self, method, *params):
        if self.proc and self.proc.poll() is not None:
            sys.exit(f"node {self.name} exited; see {self.log}")
        try:
            return self.call(method, *params)
        except OSError:
            return None

    def height(self):
        return self.call("getblockcount")

    def hash_at(self, height):
        return self.call("getblockhash", height)

    def balance(self, miner):
        return self.call("getaddressbalance", MINERS[miner][1])["confirmed"]


def wait(condition, seconds, what):
    end = time.time() + seconds
    while time.time() < end:
        if condition():
            return
        time.sleep(2)
    sys.exit(f"TIMEOUT waiting for {what}")


def same_tip(a, b):
    height = a.try_call("getblockcount")
    return (height is not None and height == b.try_call("getblockcount")
            and a.hash_at(height) == b.hash_at(height))


def step(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def mine_apart(winner, loser, base):
    """Both mine in isolation until the winner leads the loser by 2 blocks."""
    loser.start(mine=True)
    wait(lambda: loser.height() >= base + 2, 1800, f"{loser.name} to mine 2 blocks")
    loser.stop()
    loser.start()
    target = loser.height() + 2
    loser.stop()
    winner.start(mine=True)
    wait(lambda: winner.height() >= target, 1800, f"{winner.name} to reach {target}")
    winner.stop()


def check_chain(node, owners):
    """`owners` lists (miner, blocks) segments of the expected chain."""
    for miner in MINERS:
        expected = sum(n for m, n in owners if m == miner) * REWARD
        actual = node.balance(miner)
        assert actual == expected, f"{node.name}: miner {miner} has {actual}, expected {expected}"


def main():
    if not os.path.exists(BIN):
        sys.exit(f"missing {BIN}: cargo build --release -p adel-node")
    work = tempfile.mkdtemp(prefix="adel-reorg-")
    step(f"working in {work}")
    a, b, c = (Node(work, name, i) for i, name in enumerate("ABC"))
    nodes = [a, b, c]
    try:
        step("partition 1: B must end up ahead of A")
        mine_apart(winner=b, loser=a, base=0)
        a.start()
        b.start()
        ha, hb = a.height(), b.height()
        assert a.hash_at(1) != b.hash_at(1), "the branches did not diverge"
        b_tip = b.hash_at(hb)
        step(f"A={ha} blocks, B={hb} blocks, different from height 1. A rejoins by dialling B")
        a.stop()
        a.start(peer=b)
        wait(lambda: same_tip(a, b), 180, "A to reorganise onto B")
        assert a.hash_at(hb) == b_tip
        for node in (a, b):
            check_chain(node, [("B", hb)])
        step(f"PASS 1: both on B's chain at {hb}; A's {ha} rewards are gone")
        a.stop()
        b.stop()

        step("partition 2: from the common tip, A must end up ahead of B")
        common = hb
        mine_apart(winner=a, loser=b, base=common)
        fork = common + 1
        a.start()
        ha, a_branch = a.height(), a.hash_at(fork)
        a.stop()
        b.start(mine=True)
        hb = b.height()
        assert ha > hb > common, (ha, hb, common)
        assert b.hash_at(fork) != a_branch, "the branches did not diverge"
        step(f"common={common}, A={ha}, B={hb}. A mines and dials B, which stays up")
        a.start(mine=True, peer=b)
        wait(lambda: b.hash_at(fork) == a_branch and same_tip(a, b), 900, "B to reorganise onto A")
        a.stop()
        b.stop()
        # Stop mining to compare a tip that no longer moves.
        a.start()
        b.start(peer=a)
        wait(lambda: same_tip(a, b), 300, "A and B to agree")
        height = a.height()
        for node in (a, b):
            assert node.hash_at(fork) == a_branch
            total = node.balance("A") + node.balance("B")
            assert total == height * REWARD, f"{node.name}: {total} != {height} rewards"
            assert node.balance("A") >= (ha - common) * REWARD
        mined_a = a.balance("A") // REWARD
        step(f"PASS 2: both at {height}; only the rewards of the winning branch exist")

        step("fresh node C syncs from scratch")
        c.start(peer=a)
        wait(lambda: same_tip(c, a), 300, "C to sync")
        check_chain(c, [("B", height - mined_a), ("A", mined_a)])
        step(f"PASS 3: C at {height} with the same tip and balances")
        step("ALL PASSED")
    finally:
        for node in nodes:
            node.stop()
        if sys.exc_info()[0] is None:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
