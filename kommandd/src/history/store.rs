//! The history file: SQLite, 0600, on the Mac. One table of changes (each with the diff that
//! undoes it), the last known state of each object, and the time ranges really recorded.
//!
//! Writes are grouped: a transaction opens at the first one and `commit` closes it (once a second
//! at most). A crash loses that second, and the next start finds the difference by itself.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::Value;

use super::clean::{self, Change};

const PAGE: u64 = 4096;
/// Rows a view may look at in one go: the newest ones.
pub const MAX_ROWS: usize = 50_000;

/// Of the tables below. A file of another version is left alone.
const VERSION: i64 = 2;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS objects(
  ctx TEXT NOT NULL, uid TEXT NOT NULL, kind TEXT NOT NULL, res TEXT, ns TEXT NOT NULL, name TEXT NOT NULL,
  app TEXT NOT NULL, since INTEGER NOT NULL, at INTEGER NOT NULL, deleted INTEGER, manual TEXT, writers TEXT NOT NULL, state TEXT NOT NULL,
  PRIMARY KEY(ctx, uid));
CREATE INDEX IF NOT EXISTS objects_name ON objects(ctx, kind, ns, name);
CREATE TABLE IF NOT EXISTS changes(
  id INTEGER PRIMARY KEY AUTOINCREMENT, ctx TEXT NOT NULL, at INTEGER NOT NULL, after INTEGER, what TEXT NOT NULL,
  uid TEXT NOT NULL, kind TEXT NOT NULL, res TEXT, ns TEXT NOT NULL, name TEXT NOT NULL, app TEXT NOT NULL,
  rv TEXT, actor TEXT, flags INTEGER NOT NULL DEFAULT 0, n INTEGER NOT NULL DEFAULT 1,
  summary TEXT NOT NULL, diff TEXT, key TEXT);
CREATE INDEX IF NOT EXISTS changes_at ON changes(ctx, at);
CREATE INDEX IF NOT EXISTS changes_uid ON changes(ctx, uid, id);
CREATE UNIQUE INDEX IF NOT EXISTS changes_key ON changes(ctx, key) WHERE key IS NOT NULL;
CREATE TABLE IF NOT EXISTS ranges(id INTEGER PRIMARY KEY, ctx TEXT NOT NULL, start INTEGER NOT NULL, stop INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS contexts(ctx TEXT PRIMARY KEY, used INTEGER NOT NULL, cluster TEXT);
CREATE TABLE IF NOT EXISTS meta(name TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// The change makes new pods.
pub const TEMPLATE: i64 = 1;
/// Only Argo CD's own status, and nothing broken: its sync says the same.
pub const QUIET: i64 = 2;

pub struct Store {
    w: Mutex<Connection>,
    /// Reads don't wait for writes (WAL).
    r: Mutex<Connection>,
    pub path: PathBuf,
    max_bytes: AtomicU64,
    /// When the open transaction began: a failed one loses what came since.
    began: AtomicI64,
}

/// An object as last recorded.
#[derive(Debug, Clone)]
pub struct Known {
    pub at: i64,
    pub state: Value,
    pub deleted: Option<i64>,
    pub manual: Option<String>,
    /// Its managedFields entries then: one that is not here has written since.
    pub writers: Vec<Writer>,
}

/// An entry of managedFields: (manager, time, of the status).
pub type Writer = (String, i64, bool);

/// A row to add; `key`: the same row again updates it instead (an event's count).
#[derive(Debug, Clone, Default)]
pub struct New<'a> {
    pub at: i64,
    pub after: Option<i64>,
    pub what: &'a str,
    pub uid: &'a str,
    pub kind: &'a str,
    pub res: Option<&'a str>,
    pub ns: &'a str,
    pub name: &'a str,
    pub app: &'a str,
    pub rv: Option<&'a str>,
    pub actor: Option<&'a str>,
    pub flags: i64,
    pub n: i64,
    pub summary: &'a str,
    pub diff: Option<&'a [Change]>,
    pub key: Option<&'a str>,
}

/// A change without its text: what the lanes are made of.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Light {
    pub id: i64,
    pub at: i64,
    pub after: Option<i64>,
    pub what: String,
    pub kind: String,
    pub ns: String,
    pub name: String,
    pub app: String,
    pub actor: Option<String>,
    pub flags: i64,
}

#[derive(Debug, Clone)]
pub struct Full {
    pub light: Light,
    pub uid: String,
    pub res: Option<String>,
    pub rv: Option<String>,
    pub n: i64,
    pub summary: String,
}

/// A line about a node.
pub struct NodeRow {
    pub at: i64,
    pub name: String,
    pub summary: String,
    pub key: Option<String>,
    pub diff: Vec<Change>,
}

const LIGHT: &str = "id, at, after, what, kind, ns, name, app, actor, flags";

fn light(r: &Row) -> rusqlite::Result<Light> {
    Ok(Light {
        id: r.get(0)?,
        at: r.get(1)?,
        after: r.get(2)?,
        what: r.get(3)?,
        kind: r.get(4)?,
        ns: r.get(5)?,
        name: r.get(6)?,
        app: r.get(7)?,
        actor: r.get(8)?,
        flags: r.get(9)?,
    })
}

fn connect(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    // nothing outside our folder: no temporary file elsewhere
    c.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA cache_size = -4096;")?;
    Ok(c)
}

/// SQLite says the file is not, or no longer, a database.
pub fn damaged(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    e.chain()
        .filter_map(|e| e.downcast_ref::<rusqlite::Error>())
        .any(|e| matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase)))
}

fn move_away(path: &Path) -> String {
    format!("move {0} away (with {0}-wal and {0}-shm if they exist), then restart kommandd: a new history will start", path.display())
}

impl Store {
    /// `key`: a fingerprint of the marks' key. With another one every Secret would look changed.
    pub fn open(dir: &Path, max_bytes: u64, key: &str) -> Result<Store> {
        let path = dir.join("history.db");
        Store::open_file(dir, max_bytes, key).map_err(|e| {
            if damaged(&e) {
                e.context(format!("damaged file: {}", move_away(&path)))
            } else {
                e
            }
        })
    }

    fn open_file(dir: &Path, max_bytes: u64, key: &str) -> Result<Store> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let path = dir.join("history.db");
        // before SQLite touches it; its -wal and -shm files take the same mode
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let c = connect(&path)?;
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(
            version == 0 || version == VERSION,
            "file from another version of Kommand ({version}, expected {VERSION}): {}",
            move_away(&path)
        );
        // secure_delete: what retention removes is really gone from the file
        c.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON; PRAGMA journal_size_limit = 4194304;",
        )?;
        // the hard stop, should purging not be enough
        c.execute_batch(&format!("PRAGMA max_page_count = {};", max_bytes / PAGE))?;
        c.execute_batch(SCHEMA)?;
        c.execute_batch(&format!("PRAGMA user_version = {VERSION};"))?;
        // its marks were once in French: left so, every masked value would look changed
        c.execute_batch(
            "BEGIN;
             UPDATE objects SET state = replace(state, '<masqué ', '<masked ') WHERE NOT EXISTS (SELECT 1 FROM meta WHERE name = 'mark');
             UPDATE changes SET diff = replace(diff, '<masqué ', '<masked ') WHERE NOT EXISTS (SELECT 1 FROM meta WHERE name = 'mark');
             INSERT OR IGNORE INTO meta VALUES ('mark', 'masked'); COMMIT;",
        )?;
        c.execute("INSERT OR IGNORE INTO meta VALUES ('key', ?)", [key])?;
        let of: String = c.query_row("SELECT value FROM meta WHERE name = 'key'", [], |r| {
            r.get(0)
        })?;
        anyhow::ensure!(
            of == key,
            "the Keychain key (kommandd-history-key) is no longer the one of this file, all Secrets would look changed: {}",
            move_away(&path)
        );
        Ok(Store {
            w: Mutex::new(c),
            r: Mutex::new(connect(&path)?),
            path,
            max_bytes: AtomicU64::new(max_bytes),
            began: AtomicI64::new(i64::MAX),
        })
    }

    /// Another bound for the file; the next clean-up brings it under.
    pub fn limit(&self, max_bytes: u64) -> Result<()> {
        let c = self.w.lock().unwrap();
        c.execute_batch(&format!("PRAGMA max_page_count = {};", max_bytes / PAGE))?;
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        Ok(())
    }

    fn write<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let c = self.w.lock().unwrap();
        // asked to SQLite, not remembered: a full disk makes it drop the transaction by itself
        if c.is_autocommit() {
            c.execute_batch("BEGIN")?;
            self.began.store(crate::triage::now_s(), Ordering::Relaxed);
        }
        Ok(f(&c)?)
    }

    pub fn began(&self) -> i64 {
        self.began.load(Ordering::Relaxed)
    }

    /// Whether writing works again after a failure.
    pub fn probe(&self) -> Result<()> {
        self.write(|c| {
            c.execute(
                "INSERT OR REPLACE INTO meta VALUES ('probe', hex(randomblob(4096)))",
                [],
            )
        })?;
        self.commit()
    }

    pub fn commit(&self) -> Result<()> {
        let c = self.w.lock().unwrap();
        if !c.is_autocommit() {
            if let Err(e) = c.execute_batch("COMMIT") {
                let _ = c.execute_batch("ROLLBACK");
                return Err(e.into());
            }
        }
        Ok(())
    }

    // ---- recording (reads here see what is not committed yet) ----

    pub fn known(&self, ctx: &str, uid: &str) -> Result<Option<Known>> {
        self.write(|c| {
            c.prepare_cached(
                "SELECT at, state, deleted, manual, writers FROM objects WHERE ctx = ? AND uid = ?",
            )?
            .query_row(params![ctx, uid], |r| {
                Ok(Known {
                    at: r.get(0)?,
                    state: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or(Value::Null),
                    deleted: r.get(2)?,
                    manual: r.get(3)?,
                    writers: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                })
            })
            .optional()
        })
    }

    /// The object's last state; `since` is kept from the first time.
    pub fn save(
        &self,
        ctx: &str,
        o: &New,
        state: &Value,
        manual: Option<&str>,
        writers: &[Writer],
    ) -> Result<()> {
        let writers = serde_json::to_string(writers)?;
        self.write(|c| {
            c.prepare_cached(
                "INSERT INTO objects(ctx, uid, kind, res, ns, name, app, since, at, manual, state, writers)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, ?11)
                 ON CONFLICT(ctx, uid) DO UPDATE SET res = ?4, app = ?7, at = ?8, manual = ?9, state = ?10, writers = ?11, deleted = NULL",
            )?
            .execute(params![ctx, o.uid, o.kind, o.res, o.ns, o.name, o.app, o.at, manual, state.to_string(), writers])
            .map(|_| ())
        })
    }

    pub fn add(&self, ctx: &str, o: &New) -> Result<()> {
        let diff = o.diff.map(|d| serde_json::to_string(d).unwrap_or_default());
        self.write(|c| {
            c.prepare_cached(
                "INSERT INTO changes(ctx, at, after, what, uid, kind, res, ns, name, app, rv, actor, flags, n, summary, diff, key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(ctx, key) WHERE key IS NOT NULL
                 DO UPDATE SET at = ?2, n = ?14, summary = ?15, kind = ?6, res = ?7, name = ?9, app = ?10 WHERE ?14 > n",
            )?
            .execute(params![
                ctx, o.at, o.after, o.what, o.uid, o.kind, o.res, o.ns, o.name, o.app, o.rv, o.actor, o.flags,
                o.n, o.summary, diff, o.key
            ])
            .map(|_| ())
        })
    }

    pub fn set_writers(&self, ctx: &str, uid: &str, writers: &[Writer]) -> Result<()> {
        let writers = serde_json::to_string(writers)?;
        self.write(|c| {
            c.prepare_cached("UPDATE objects SET writers = ?3 WHERE ctx = ?1 AND uid = ?2")?
                .execute(params![ctx, uid, writers])
                .map(|_| ())
        })
    }

    pub fn mark_deleted(&self, ctx: &str, uid: &str, at: i64) -> Result<()> {
        self.write(|c| {
            c.execute(
                "UPDATE objects SET deleted = ?3, at = ?3 WHERE ctx = ?1 AND uid = ?2",
                params![ctx, uid, at],
            )
            .map(|_| ())
        })
    }

    /// The objects of a kind believed to exist.
    pub fn alive(&self, ctx: &str, kind: &str) -> Result<Vec<String>> {
        self.write(|c| {
            c.prepare_cached(
                "SELECT uid FROM objects WHERE ctx = ? AND kind = ? AND deleted IS NULL",
            )?
            .query_map(params![ctx, kind], |r| r.get(0))?
            .collect()
        })
    }

    /// (kind, res, ns, name, app) of a live object we know.
    #[allow(clippy::type_complexity)]
    pub fn identity(
        &self,
        ctx: &str,
        uid: &str,
    ) -> Result<Option<(String, Option<String>, String, String, String)>> {
        self.write(|c| {
            c.prepare_cached(
                "SELECT kind, res, ns, name, app FROM objects WHERE ctx = ? AND uid = ? AND deleted IS NULL",
            )?
            .query_row(params![ctx, uid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()
        })
    }

    // ---- what was really recorded ----

    pub fn start_range(&self, ctx: &str, at: i64) -> Result<i64> {
        self.write(|c| {
            c.execute(
                "INSERT INTO ranges(ctx, start, stop) VALUES (?1, ?2, ?2)",
                params![ctx, at],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Where a range ends so far. May be earlier than written: what came after was lost.
    pub fn end_range(&self, id: i64, to: i64) -> Result<()> {
        self.write(|c| {
            c.execute(
                "UPDATE ranges SET stop = max(start, ?2) WHERE id = ?1",
                params![id, to],
            )
            .map(|_| ())
        })
    }

    pub fn last_recorded(&self, ctx: &str) -> Result<Option<i64>> {
        self.write(|c| {
            c.query_row("SELECT max(stop) FROM ranges WHERE ctx = ?", [ctx], |r| {
                r.get(0)
            })
        })
    }

    // ---- contexts someone looked at ----

    pub fn used(&self, ctx: &str, at: i64) -> Result<()> {
        self.write(|c| {
            c.execute(
                "INSERT INTO contexts(ctx, used) VALUES (?1, ?2) ON CONFLICT(ctx) DO UPDATE SET used = ?2",
                params![ctx, at],
            )
            .map(|_| ())
        })
    }

    /// A context is about to be recorded, whether or not someone looks at it.
    pub fn know(&self, ctx: &str, at: i64) -> Result<()> {
        self.write(|c| {
            c.execute(
                "INSERT OR IGNORE INTO contexts(ctx, used) VALUES (?1, ?2)",
                params![ctx, at],
            )
            .map(|_| ())
        })
    }

    /// `ctx` names the cluster of this `uid` (empty: unknown) and `address` now. Named another one
    /// before: that one's history is put aside (and comes back if the name does), never mixed.
    /// True when it was so.
    pub fn claim(&self, ctx: &str, uid: &str, address: &str) -> Result<bool> {
        if uid.is_empty() && address.is_empty() {
            return Ok(false);
        }
        // the uid when both have one: a cluster may change address
        let same = |old: &str| {
            let (u, a) = old.split_once('/').unwrap_or((old, ""));
            if !u.is_empty() && !uid.is_empty() {
                u == uid
            } else {
                a.is_empty() || address.is_empty() || a == address
            }
        };
        let aside = |id: &str| format!("{ctx}\u{1}{id}");
        self.write(|c| {
            let old: Option<String> = c
                .query_row("SELECT cluster FROM contexts WHERE ctx = ?", [ctx], |r| r.get(0))
                .optional()?
                .flatten();
            let moved = old.as_deref().is_some_and(|o| !same(o));
            // what is not known today was perhaps known before
            let known = old.as_deref().filter(|_| !moved).and_then(|o| o.split('/').next());
            let id = format!("{}/{address}", if uid.is_empty() { known.unwrap_or("") } else { uid });
            if let Some(old) = old.filter(|_| moved) {
                let used: i64 =
                    c.query_row("SELECT used FROM contexts WHERE ctx = ?", [ctx], |r| r.get(0))?;
                let prefix = aside("");
                let back = c
                    .prepare("SELECT ctx FROM contexts")?
                    .query_map([], |r| r.get::<_, String>(0))?
                    .filter_map(Result::ok)
                    .find(|n| n.strip_prefix(&prefix).is_some_and(same));
                let mut moves = vec![(ctx.to_string(), aside(&old))];
                moves.extend(back.map(|b| (b, ctx.to_string())));
                for (from, to) in &moves {
                    for table in ["changes", "objects", "ranges", "contexts"] {
                        c.execute(
                            &format!("UPDATE {table} SET ctx = ?2 WHERE ctx = ?1"),
                            [from, to],
                        )?;
                    }
                }
                c.execute(
                    "INSERT INTO contexts(ctx, used) VALUES (?1, ?2) ON CONFLICT(ctx) DO UPDATE SET used = ?2",
                    params![ctx, used],
                )?;
            }
            c.execute("UPDATE contexts SET cluster = ?2 WHERE ctx = ?1", [ctx, id.as_str()])?;
            Ok(moved)
        })
    }

    /// Forgets everything about the contexts nobody used since `before`.
    pub fn forget_unused(&self, before: i64) -> Result<()> {
        for table in ["changes", "objects", "ranges"] {
            while self.write(|c| {
                c.execute(
                    &format!(
                        "DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table}
                         WHERE ctx NOT IN (SELECT ctx FROM contexts WHERE used >= ?) LIMIT 5000)"
                    ),
                    [before],
                )
            })? > 0
            {
                self.commit()?;
            }
        }
        self.write(|c| c.execute("DELETE FROM contexts WHERE used < ?", [before]))?;
        self.commit()
    }

    pub fn used_since(&self, at: i64) -> Result<Vec<String>> {
        self.write(|c| {
            c.prepare("SELECT ctx FROM contexts WHERE used >= ?")?
                .query_map([at], |r| r.get(0))?
                .collect()
        })
    }

    // ---- retention ----

    /// Bytes in use (free pages left out).
    pub fn size(&self) -> Result<u64> {
        self.write(|c| {
            let n = |p: &str| c.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0));
            Ok((n("page_count")? - n("freelist_count")?) as u64 * PAGE)
        })
    }

    /// Drops what is older than `cutoff`, then the oldest rows until the file is under 80 % of its
    /// bound. By slices, so the recorder never waits long. Ranges follow: a time whose changes are
    /// gone is no longer a recorded time.
    pub fn purge(&self, cutoff: i64) -> Result<()> {
        const SLICE: i64 = 5000;
        loop {
            let n = self.write(|c| {
                c.execute(
                    "DELETE FROM changes WHERE id IN (SELECT id FROM changes WHERE at < ? LIMIT ?)",
                    params![cutoff, SLICE],
                )
            })?;
            self.commit()?;
            if n < SLICE as usize {
                break;
            }
        }
        let mut floor = cutoff;
        while self.size()? > self.max_bytes.load(Ordering::Relaxed) / 10 * 8 {
            let last: Option<i64> = self.write(|c| {
                c.query_row(
                    "SELECT max(at) FROM (SELECT at FROM changes ORDER BY at LIMIT ?)",
                    [SLICE],
                    |r| r.get(0),
                )
            })?;
            let Some(last) = last else { break };
            floor = floor.max(last + 1);
            self.write(|c| c.execute("DELETE FROM changes WHERE at <= ?", [last]))?;
            self.commit()?;
        }
        self.write(|c| {
            c.execute("DELETE FROM objects WHERE deleted < ?", [floor])?;
            c.execute("DELETE FROM ranges WHERE stop < ?", [floor])?;
            c.execute("UPDATE ranges SET start = ?1 WHERE start < ?1", [floor])?;
            Ok(())
        })?;
        self.commit()?;
        let c = self.w.lock().unwrap();
        if c.is_autocommit() {
            c.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);")?;
        }
        drop(c);
        self.limit(self.max_bytes.load(Ordering::Relaxed)) // SQLite takes no limit under the size it had
    }

    // ---- reading ----

    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        Ok(f(&self.r.lock().unwrap())?)
    }

    pub fn ranges(&self, ctx: &str, from: i64) -> Result<Vec<(i64, i64)>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT start, stop FROM ranges WHERE ctx = ? AND stop >= ? ORDER BY start",
            )?
            .query_map(params![ctx, from], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })
    }

    /// The changes of `[from, to]`, newest first, at most `MAX_ROWS`.
    pub fn between(&self, ctx: &str, from: i64, to: i64) -> Result<Vec<Light>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {LIGHT} FROM changes WHERE ctx = ? AND at BETWEEN ? AND ? ORDER BY at DESC, id DESC LIMIT {MAX_ROWS}"
            ))?
            .query_map(params![ctx, from, to], light)?
            .collect()
        })
    }

    /// What was written of the cluster's nodes since `from`, oldest first: (time, name, summary, key, diff).
    pub fn of_nodes(&self, ctx: &str, from: i64) -> Result<Vec<NodeRow>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT at, name, summary, key, diff FROM changes
                 WHERE ctx = ? AND at >= ? AND kind = 'Node' ORDER BY at, id",
            )?
            .query_map(params![ctx, from], |r| {
                let diff: Option<String> = r.get(4)?;
                Ok(NodeRow {
                    at: r.get(0)?,
                    name: r.get(1)?,
                    summary: r.get(2)?,
                    key: r.get(3)?,
                    diff: diff
                        .and_then(|d| serde_json::from_str(&d).ok())
                        .unwrap_or_default(),
                })
            })?
            .collect()
        })
    }

    /// The objects made, changed or deleted in `[from, to]`, each by its last change, newest first:
    /// events and restarts, however many, hide none of them.
    pub fn changed(&self, ctx: &str, from: i64, to: i64, limit: usize) -> Result<Vec<Light>> {
        self.read(|c| {
            // SQLite takes the other columns from the row that has the max
            c.prepare_cached(&format!(
                "SELECT {LIGHT}, max(at) AS last FROM changes WHERE ctx = ? AND at BETWEEN ? AND ?
                 AND what IN ('created', 'changed', 'deleted')
                 GROUP BY kind, ns, name ORDER BY last DESC LIMIT ?"
            ))?
            .query_map(params![ctx, from, to, limit as i64], light)?
            .collect()
        })
    }

    pub fn full(&self, ctx: &str, id: i64) -> Result<Option<(Full, Vec<Change>)>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {LIGHT}, uid, res, rv, n, summary, diff FROM changes WHERE ctx = ? AND id = ?"
            ))?
            .query_row(params![ctx, id], |r| {
                let diff: Option<String> = r.get(15)?;
                Ok((
                    Full {
                        light: light(r)?,
                        uid: r.get(10)?,
                        res: r.get(11)?,
                        rv: r.get(12)?,
                        n: r.get(13)?,
                        summary: r.get(14)?,
                    },
                    diff.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default(),
                ))
            })
            .optional()
        })
    }

    /// The object's state just before change `id` (`None`: it did not exist) and just after.
    pub fn around(&self, ctx: &str, uid: &str, id: i64) -> Result<(Option<Value>, Option<Value>)> {
        let after = self.rewind(ctx, uid, |x, _| x > id)?;
        let before = self.rewind(ctx, uid, |x, _| x >= id)?;
        Ok((before, after))
    }

    pub fn state_at(&self, ctx: &str, uid: &str, at: i64) -> Result<Option<Value>> {
        self.rewind(ctx, uid, |_, t| t > at)
    }

    /// The last state with the changes that `undone(id, at)` designates taken back, newest first.
    fn rewind(
        &self,
        ctx: &str,
        uid: &str,
        undone: impl Fn(i64, i64) -> bool,
    ) -> Result<Option<Value>> {
        self.read(|c| {
            // one snapshot for both reads: a change recorded in between would not be undone
            let tx = c.unchecked_transaction()?;
            let last: Option<(String, Option<i64>)> = tx
                .prepare_cached("SELECT state, deleted FROM objects WHERE ctx = ? AND uid = ?")?
                .query_row(params![ctx, uid], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((text, deleted)) = last else {
                return Ok(None);
            };
            let mut state: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let mut exists = deleted.is_none();
            let mut q = tx.prepare_cached(
                "SELECT id, at, what, diff FROM changes WHERE ctx = ? AND uid = ?
                 AND what IN ('created', 'changed', 'deleted') ORDER BY id DESC",
            )?;
            let mut rows = q.query(params![ctx, uid])?;
            while let Some(r) = rows.next()? {
                if !undone(r.get(0)?, r.get(1)?) {
                    break;
                }
                match r.get::<_, String>(2)?.as_str() {
                    "deleted" => exists = true,
                    "created" => exists = false,
                    _ => {
                        let d: String = r.get(3)?;
                        clean::undo(
                            &mut state,
                            &serde_json::from_str::<Vec<Change>>(&d).unwrap_or_default(),
                        );
                    }
                }
            }
            Ok(exists.then_some(state))
        })
    }

    /// (kind, res, ns, name, manual JSON) of the live objects someone changed by hand.
    #[allow(clippy::type_complexity)]
    pub fn manual(
        &self,
        ctx: &str,
    ) -> Result<Vec<(String, Option<String>, String, String, String)>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT kind, res, ns, name, manual FROM objects WHERE ctx = ? AND deleted IS NULL AND manual IS NOT NULL",
            )?
            .query_map([ctx], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect()
        })
    }

    /// The uid(s) a (kind, ns, name) had, oldest first: a recreated object has another one.
    pub fn uids(&self, ctx: &str, kind: &str, ns: &str, name: &str) -> Result<Vec<String>> {
        self.read(|c| {
            c.prepare_cached("SELECT uid FROM objects WHERE ctx = ? AND kind = ? AND ns = ? AND name = ? ORDER BY since")?
                .query_map(params![ctx, kind, ns, name], |r| r.get(0))?
                .collect()
        })
    }
}
