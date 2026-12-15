//! SQLite accounting: shares, found blocks, balances and payouts.
//!
//! Addresses are stored as the 40-hex form of the 20-byte public-key hash, so
//! every input encoding (bech32m or hex) maps to one canonical key.
//!
//! Money only moves inside SQL transactions: a block's credits become balances
//! in one step, and a payout debits balances in the same step that records it.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub struct Db {
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayoutRow {
    pub id: i64,
    pub txid: String,
    pub raw_hex: String,
    pub status: String,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub shares: i64,
    pub blocks_pending: i64,
    pub blocks_matured: i64,
    pub blocks_orphaned: i64,
    pub owed_sat: i64,
    pub paid_sat: i64,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS shares (
                 id      INTEGER PRIMARY KEY AUTOINCREMENT,
                 address TEXT NOT NULL,
                 weight  INTEGER NOT NULL,
                 height  INTEGER NOT NULL,
                 ts      INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS blocks (
                 hash   TEXT PRIMARY KEY,
                 height INTEGER NOT NULL,
                 reward INTEGER NOT NULL,
                 status TEXT NOT NULL            -- pending | matured | orphaned
             );
             CREATE TABLE IF NOT EXISTS credits (
                 block_hash TEXT NOT NULL,
                 address    TEXT NOT NULL,
                 amount     INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS balances (
                 address TEXT PRIMARY KEY,
                 amount  INTEGER NOT NULL CHECK (amount >= 0)
             );
             CREATE TABLE IF NOT EXISTS payouts (
                 id      INTEGER PRIMARY KEY AUTOINCREMENT,
                 txid    TEXT NOT NULL,
                 raw_hex TEXT NOT NULL,
                 status  TEXT NOT NULL,          -- pending | sent | confirmed
                 total   INTEGER NOT NULL,
                 ts      INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS payout_items (
                 payout_id INTEGER NOT NULL,
                 address   TEXT NOT NULL,
                 amount    INTEGER NOT NULL
             );",
        )?;
        Ok(Db { conn })
    }

    // ── Shares ───────────────────────────────────────────────────────────────

    pub fn add_share(&self, address: &str, weight: u64, height: u64, ts: u64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO shares (address, weight, height, ts) VALUES (?1, ?2, ?3, ?4)",
            params![address, weight as i64, height as i64, ts as i64],
        )?;
        Ok(())
    }

    /// Shares newest first, until their weight reaches `window` (inclusive of
    /// the share that crosses it).
    pub fn window_shares(&self, window: u128) -> Result<Vec<(String, u64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT address, weight FROM shares ORDER BY id DESC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        let mut total: u128 = 0;
        while let Some(row) = rows.next()? {
            let addr: String = row.get(0)?;
            let w: i64 = row.get(1)?;
            total += w.max(0) as u128;
            out.push((addr, w.max(0) as u64));
            if total >= window {
                break;
            }
        }
        Ok(out)
    }

    /// Delete shares that can no longer fall inside a window of `2 * window`.
    pub fn prune_shares(&self, window: u128) -> Result<usize> {
        let keep = window.saturating_mul(2);
        let mut stmt = self
            .conn
            .prepare("SELECT id, weight FROM shares ORDER BY id DESC")?;
        let mut rows = stmt.query([])?;
        let mut total: u128 = 0;
        let mut boundary: Option<i64> = None;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let w: i64 = row.get(1)?;
            total += w.max(0) as u128;
            if total >= keep {
                boundary = Some(id);
                break;
            }
        }
        match boundary {
            Some(id) => Ok(self.conn.execute("DELETE FROM shares WHERE id < ?1", params![id])?),
            None => Ok(0),
        }
    }

    // ── Blocks ───────────────────────────────────────────────────────────────

    /// Record a block the pool found, with the per-miner credits fixed now.
    pub fn insert_block(
        &mut self,
        hash: &str,
        height: u64,
        reward: u64,
        credits: &[(String, u64)],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO blocks (hash, height, reward, status) VALUES (?1, ?2, ?3, 'pending')",
            params![hash, height as i64, reward as i64],
        )?;
        for (addr, amount) in credits {
            tx.execute(
                "INSERT INTO credits (block_hash, address, amount) VALUES (?1, ?2, ?3)",
                params![hash, addr, *amount as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pending_blocks(&self) -> Result<Vec<(u64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT height, hash FROM blocks WHERE status = 'pending' ORDER BY height")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn mark_orphaned(&mut self, hash: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE blocks SET status = 'orphaned' WHERE hash = ?1 AND status = 'pending'", params![hash])?;
        tx.execute("DELETE FROM credits WHERE block_hash = ?1", params![hash])?;
        tx.commit()?;
        Ok(())
    }

    /// The block matured: its credits become spendable balances.
    pub fn mature_block(&mut self, hash: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE blocks SET status = 'matured' WHERE hash = ?1 AND status = 'pending'",
            params![hash],
        )?;
        if changed == 1 {
            tx.execute(
                "INSERT INTO balances (address, amount)
                 SELECT address, SUM(amount) FROM credits WHERE block_hash = ?1 GROUP BY address
                 ON CONFLICT(address) DO UPDATE SET amount = amount + excluded.amount",
                params![hash],
            )?;
            tx.execute("DELETE FROM credits WHERE block_hash = ?1", params![hash])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ── Balances and payouts ─────────────────────────────────────────────────

    pub fn balance(&self, address: &str) -> Result<u64> {
        let v: Option<i64> = self
            .conn
            .query_row("SELECT amount FROM balances WHERE address = ?1", params![address], |r| r.get(0))
            .optional()?;
        Ok(v.unwrap_or(0) as u64)
    }

    /// Balances at or above `min`, largest first.
    pub fn payable(&self, min: u64, limit: usize) -> Result<Vec<(String, u64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT address, amount FROM balances WHERE amount >= ?1 ORDER BY amount DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![min as i64, limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Debit `items` from the balances and record the payout, atomically.
    /// Fails (and changes nothing) if any balance is too small.
    pub fn create_payout(&mut self, txid: &str, raw_hex: &str, items: &[(String, u64)], ts: u64) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let mut total: u64 = 0;
        for (addr, amount) in items {
            let changed = tx.execute(
                "UPDATE balances SET amount = amount - ?2 WHERE address = ?1 AND amount >= ?2",
                params![addr, *amount as i64],
            )?;
            if changed != 1 {
                bail!("balance of {addr} is below the payout of {amount}");
            }
            total += amount;
        }
        tx.execute(
            "INSERT INTO payouts (txid, raw_hex, status, total, ts) VALUES (?1, ?2, 'pending', ?3, ?4)",
            params![txid, raw_hex, total as i64, ts as i64],
        )?;
        let id = tx.last_insert_rowid();
        for (addr, amount) in items {
            tx.execute(
                "INSERT INTO payout_items (payout_id, address, amount) VALUES (?1, ?2, ?3)",
                params![id, addr, *amount as i64],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// The node will never accept this payout: give its amounts back to the
    /// balances and close it. A confirmed payout is never touched.
    pub fn fail_payout(&mut self, id: i64) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE payouts SET status = 'failed' WHERE id = ?1 AND status IN ('pending', 'sent')",
            params![id],
        )?;
        if changed == 1 {
            tx.execute(
                "INSERT INTO balances (address, amount)
                 SELECT address, amount FROM payout_items WHERE payout_id = ?1
                 ON CONFLICT(address) DO UPDATE SET amount = amount + excluded.amount",
                params![id],
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn payouts_not_confirmed(&self) -> Result<Vec<PayoutRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, txid, raw_hex, status FROM payouts WHERE status IN ('pending', 'sent') ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PayoutRow { id: r.get(0)?, txid: r.get(1)?, raw_hex: r.get(2)?, status: r.get(3)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_payout_status(&self, id: i64, status: &str) -> Result<()> {
        self.conn
            .execute("UPDATE payouts SET status = ?2 WHERE id = ?1", params![id, status])?;
        Ok(())
    }

    pub fn stats(&self) -> Result<Stats> {
        let one = |sql: &str| -> Result<i64> { Ok(self.conn.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))?.unwrap_or(0)) };
        Ok(Stats {
            shares: one("SELECT COUNT(*) FROM shares")?,
            blocks_pending: one("SELECT COUNT(*) FROM blocks WHERE status = 'pending'")?,
            blocks_matured: one("SELECT COUNT(*) FROM blocks WHERE status = 'matured'")?,
            blocks_orphaned: one("SELECT COUNT(*) FROM blocks WHERE status = 'orphaned'")?,
            owed_sat: one("SELECT SUM(amount) FROM balances")?,
            paid_sat: one("SELECT SUM(total) FROM payouts")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credits() -> Vec<(String, u64)> {
        vec![("aa".into(), 700), ("bb".into(), 300)]
    }

    #[test]
    fn window_returns_newest_shares_until_weight_reached() {
        let db = Db::open_in_memory().unwrap();
        db.add_share("old", 100, 1, 0).unwrap();
        db.add_share("mid", 100, 1, 0).unwrap();
        db.add_share("new", 100, 1, 0).unwrap();
        let w = db.window_shares(150).unwrap();
        assert_eq!(w, vec![("new".into(), 100), ("mid".into(), 100)]);
    }

    #[test]
    fn prune_keeps_two_windows() {
        let db = Db::open_in_memory().unwrap();
        for _ in 0..10 {
            db.add_share("a", 10, 1, 0).unwrap();
        }
        assert_eq!(db.prune_shares(20).unwrap(), 6); // keeps 4 x 10 = two windows of 20
        assert_eq!(db.stats().unwrap().shares, 4);
        assert_eq!(db.prune_shares(1_000).unwrap(), 0);
    }

    #[test]
    fn credits_only_become_balances_when_the_block_matures() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_block("h1", 5, 1_000, &credits()).unwrap();
        assert_eq!(db.balance("aa").unwrap(), 0);
        assert_eq!(db.pending_blocks().unwrap(), vec![(5, "h1".to_string())]);
        db.mature_block("h1").unwrap();
        assert_eq!(db.balance("aa").unwrap(), 700);
        assert_eq!(db.balance("bb").unwrap(), 300);
        db.mature_block("h1").unwrap(); // idempotent
        assert_eq!(db.balance("aa").unwrap(), 700);
        assert!(db.pending_blocks().unwrap().is_empty());
    }

    #[test]
    fn orphaned_block_pays_nothing() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_block("h1", 5, 1_000, &credits()).unwrap();
        db.mark_orphaned("h1").unwrap();
        db.mature_block("h1").unwrap();
        assert_eq!(db.balance("aa").unwrap(), 0);
        assert_eq!(db.stats().unwrap().blocks_orphaned, 1);
    }

    #[test]
    fn failed_payout_gives_the_money_back_exactly_once() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_block("h1", 5, 1_000, &credits()).unwrap();
        db.mature_block("h1").unwrap();
        let id = db.create_payout("tx1", "00", &[("aa".into(), 700), ("bb".into(), 300)], 0).unwrap();
        assert_eq!(db.balance("aa").unwrap(), 0);
        assert!(db.fail_payout(id).unwrap());
        assert_eq!(db.balance("aa").unwrap(), 700);
        assert_eq!(db.balance("bb").unwrap(), 300);
        assert!(!db.fail_payout(id).unwrap(), "second refund must be a no-op");
        assert_eq!(db.balance("aa").unwrap(), 700);
        assert!(db.payouts_not_confirmed().unwrap().is_empty());
    }

    #[test]
    fn confirmed_payout_cannot_be_refunded() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_block("h1", 5, 1_000, &credits()).unwrap();
        db.mature_block("h1").unwrap();
        let id = db.create_payout("tx1", "00", &[("aa".into(), 700)], 0).unwrap();
        db.set_payout_status(id, "confirmed").unwrap();
        assert!(!db.fail_payout(id).unwrap());
        assert_eq!(db.balance("aa").unwrap(), 0);
    }

    #[test]
    fn payout_debits_atomically_and_never_overdraws() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_block("h1", 5, 1_000, &credits()).unwrap();
        db.mature_block("h1").unwrap();
        assert_eq!(db.payable(500, 10).unwrap(), vec![("aa".to_string(), 700)]);

        // The second item overdraws: nothing may be debited.
        let bad = vec![("aa".to_string(), 700), ("bb".to_string(), 301)];
        assert!(db.create_payout("tx0", "00", &bad, 0).is_err());
        assert_eq!(db.balance("aa").unwrap(), 700);

        let id = db.create_payout("tx1", "00", &[("aa".into(), 700)], 0).unwrap();
        assert_eq!(db.balance("aa").unwrap(), 0);
        let rows = db.payouts_not_confirmed().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "pending");
        db.set_payout_status(id, "confirmed").unwrap();
        assert!(db.payouts_not_confirmed().unwrap().is_empty());
        assert_eq!(db.stats().unwrap().paid_sat, 700);
    }
}
