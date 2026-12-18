//! The Logbook: a record of every Flare, kept on the PC that hosts the hub.
//!
//! Each hub session adds one row to `sessions`, and every Flare one row to
//! `flares`, written when it is sent and updated when it is claimed,
//! released, shown at the front, resolved or cancelled. Rows are written as
//! things happen, so nothing is lost if the hub PC shuts down mid-session.
//! It also counts how often a Flare's screen was viewed (Beam), but never
//! keeps the screen itself.
//!
//! It holds no names or student IDs: only the PC number, the optional task
//! number, the question text and times. Only this PC has the file, and only
//! the assistant who hosts the hub can export it (as CSV).
//!
//! The hub never depends on it: if the file cannot be opened or written,
//! the hub reports it and keeps running without a log.

use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};

/// Task numbers a student can attach to a Flare (Task 1 to Task 30).
pub const TASKS: std::ops::RangeInclusive<u32> = 1..=30;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sessions (
        id          INTEGER PRIMARY KEY,
        started_ms  INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS flares (
        session_id  INTEGER NOT NULL REFERENCES sessions(id),
        id          INTEGER NOT NULL,
        pc          INTEGER NOT NULL,
        task        INTEGER,
        question    TEXT    NOT NULL,
        sent_ms     INTEGER NOT NULL,
        claimed_ms  INTEGER,
        claimed_by  TEXT,
        released    INTEGER NOT NULL DEFAULT 0,
        closed_ms   INTEGER,
        outcome     TEXT    NOT NULL DEFAULT 'open'
                    CHECK (outcome IN ('open', 'resolved', 'cancelled')),
        projected   INTEGER NOT NULL DEFAULT 0,
        beam_views  INTEGER NOT NULL DEFAULT 0,
        beam_controls INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (session_id, id)
    );
";

/// Columns added after v0.2.0, whose Logbook files lack them.
const ADDED_COLUMNS: &[(&str, &str)] =
    &[("beam_views", "INTEGER NOT NULL DEFAULT 0"), ("beam_controls", "INTEGER NOT NULL DEFAULT 0")];

/// Columns of the exported CSV, in order.
const CSV_HEADER: &str = "session start,flare id,pc,task,question,sent,claimed,claimed by,times released,\
                          closed,outcome,seconds to claim,seconds to resolve,times shown at the front,\
                          times screen viewed,times controlled";

/// One hub session's Logbook. Flare ids restart at 1 every session, so rows
/// are keyed by (session, flare id).
pub struct Logbook {
    conn: Connection,
    session: i64,
}

impl Logbook {
    /// Opens (or creates) the Logbook file at `path` and starts a new session.
    pub fn open(path: &Path, now_ms: u64) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("could not open {}: {e}", path.display()))?;
        // WAL lets the export read the file while the hub keeps writing.
        conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
        Self::start(conn, now_ms)
    }

    /// A Logbook that lives only in memory, for tests.
    #[cfg(test)]
    pub fn open_in_memory(now_ms: u64) -> Result<Self, String> {
        Self::start(Connection::open_in_memory().map_err(|e| e.to_string())?, now_ms)
    }

    fn start(conn: Connection, now_ms: u64) -> Result<Self, String> {
        conn.execute_batch(SCHEMA).map_err(|e| format!("could not set up the Logbook: {e}"))?;
        for (column, kind) in ADDED_COLUMNS {
            if !has_column(&conn, column) {
                conn.execute_batch(&format!("ALTER TABLE flares ADD COLUMN {column} {kind}"))
                    .map_err(|e| format!("could not update the Logbook: {e}"))?;
            }
        }
        conn.execute("INSERT INTO sessions (started_ms) VALUES (?1)", params![now_ms as i64])
            .map_err(|e| e.to_string())?;
        let session = conn.last_insert_rowid();
        Ok(Logbook { conn, session })
    }

    /// A Flare was sent, or its question was edited (same id, same place in
    /// the queue). The time it was first sent is kept.
    pub fn flare_sent(&self, id: u64, pc: u32, task: Option<u32>, question: &str, sent_ms: u64) -> Result<(), String> {
        self.run(
            "INSERT INTO flares (session_id, id, pc, task, question, sent_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (session_id, id) DO UPDATE SET task = excluded.task, question = excluded.question",
            params![self.session, id as i64, pc, task, question, sent_ms as i64],
        )
    }

    /// An assistant clicked "I'll take it". The first claim time is kept, so
    /// "seconds to claim" is how long the student waited for anyone.
    pub fn claimed(&self, id: u64, by: &str, at_ms: u64) -> Result<(), String> {
        self.run(
            "UPDATE flares SET claimed_ms = COALESCE(claimed_ms, ?3), claimed_by = ?4
             WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64, at_ms as i64, by],
        )
    }

    /// An assistant let go of a Flare (or left), so it went back to waiting.
    pub fn released(&self, id: u64) -> Result<(), String> {
        self.run(
            "UPDATE flares SET released = released + 1 WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64],
        )
    }

    /// The question was shown on the projector ("Explain at the front").
    pub fn projected(&self, id: u64) -> Result<(), String> {
        self.run(
            "UPDATE flares SET projected = projected + 1 WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64],
        )
    }

    /// The student let the assistant see their screen (Beam).
    pub fn beam_viewed(&self, id: u64) -> Result<(), String> {
        self.run(
            "UPDATE flares SET beam_views = beam_views + 1 WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64],
        )
    }

    /// The student let the assistant control their PC (Beam control).
    pub fn beam_controlled(&self, id: u64) -> Result<(), String> {
        self.run(
            "UPDATE flares SET beam_controls = beam_controls + 1 WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64],
        )
    }

    pub fn resolved(&self, id: u64, at_ms: u64) -> Result<(), String> {
        self.close(id, at_ms, "resolved")
    }

    /// The student took the Flare back before anyone resolved it.
    pub fn cancelled(&self, id: u64, at_ms: u64) -> Result<(), String> {
        self.close(id, at_ms, "cancelled")
    }

    fn close(&self, id: u64, at_ms: u64, outcome: &str) -> Result<(), String> {
        self.run(
            "UPDATE flares SET closed_ms = ?3, outcome = ?4 WHERE session_id = ?1 AND id = ?2",
            params![self.session, id as i64, at_ms as i64, outcome],
        )
    }

    fn run(&self, sql: &str, params: impl rusqlite::Params) -> Result<(), String> {
        self.conn.execute(sql, params).map(|_| ()).map_err(|e| format!("Logbook: {e}"))
    }

    /// This session's Flares as (id, pc, task, outcome, times released,
    /// times shown at the front), for tests.
    #[cfg(test)]
    pub fn summary(&self) -> Vec<(u64, u32, Option<u32>, String, i64, i64)> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, pc, task, outcome, released, projected FROM flares WHERE session_id = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map([self.session], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// How often Flare `id`'s screen was viewed, for tests.
    #[cfg(test)]
    pub fn beam_views(&self, id: u64) -> i64 {
        self.conn
            .query_row("SELECT beam_views FROM flares WHERE session_id = ?1 AND id = ?2", params![self.session, id as i64], |r| r.get(0))
            .unwrap()
    }

    /// How often Flare `id`'s PC was controlled, for tests.
    #[cfg(test)]
    pub fn beam_controls(&self, id: u64) -> i64 {
        self.conn
            .query_row("SELECT beam_controls FROM flares WHERE session_id = ?1 AND id = ?2", params![self.session, id as i64], |r| r.get(0))
            .unwrap()
    }

    /// Writes every session's Flares to `out` as CSV. Returns how many rows.
    #[cfg(test)]
    pub fn export_csv(&self, out: &Path) -> Result<usize, String> {
        write_csv(&self.conn, out)
    }
}

/// Does the flares table have this column? Logbooks from older versions
/// lack the ones in ADDED_COLUMNS until the hub opens them.
fn has_column(conn: &Connection, column: &str) -> bool {
    conn.prepare("SELECT 1 FROM pragma_table_info('flares') WHERE name = ?1")
        .and_then(|mut stmt| stmt.exists([column]))
        .unwrap_or(false)
}

/// This PC's local date and time as "2026-12-12-093005", for file names. With
/// seconds, so a new export never has to replace one that is open in Excel
/// (Excel locks it).
pub fn local_stamp() -> String {
    Connection::open_in_memory()
        .and_then(|c| c.query_row("SELECT strftime('%Y-%m-%d-%H%M%S', 'now', 'localtime')", [], |r| r.get(0)))
        .unwrap_or_else(|_| "export".into())
}

/// Exports the Logbook file at `db` to `out` as CSV, reading it without
/// changing it. Returns how many Flares were written.
pub fn export_file(db: &Path, out: &Path) -> Result<usize, String> {
    if !db.exists() {
        return Err("There is no Logbook on this PC yet. It is kept on the PC that hosts the hub.".into());
    }
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("could not open the Logbook: {e}"))?;
    write_csv(&conn, out)
}

fn write_csv(conn: &Connection, out: &Path) -> Result<usize, String> {
    const LOCAL_TIME: &str = "'%Y-%m-%d %H:%M:%S', ? / 1000.0, 'unixepoch', 'localtime'";
    let time = |col: &str| format!("strftime({})", LOCAL_TIME.replace('?', col));
    // The export opens the file read-only, so a Logbook from an older version
    // may not have these columns yet: it had no Beam, so 0.
    let beam_views = if has_column(conn, "beam_views") { "f.beam_views" } else { "0" };
    let beam_controls = if has_column(conn, "beam_controls") { "f.beam_controls" } else { "0" };
    let sql = format!(
        "SELECT {session}, f.id, f.pc, f.task, f.question, {sent}, {claimed}, f.claimed_by, f.released,
                {closed}, f.outcome,
                CAST(ROUND((f.claimed_ms - f.sent_ms) / 1000.0) AS INTEGER),
                CASE WHEN f.outcome = 'resolved'
                     THEN CAST(ROUND((f.closed_ms - f.sent_ms) / 1000.0) AS INTEGER) END,
                f.projected, {beam_views}, {beam_controls}
         FROM flares f JOIN sessions s ON s.id = f.session_id
         ORDER BY s.id, f.id",
        session = time("s.started_ms"),
        sent = time("f.sent_ms"),
        claimed = time("f.claimed_ms"),
        closed = time("f.closed_ms"),
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("could not read the Logbook: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            (0..16)
                .map(|i| {
                    Ok(match row.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => String::new(),
                        rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                        rusqlite::types::ValueRef::Real(x) => x.to_string(),
                        rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                        rusqlite::types::ValueRef::Blob(_) => String::new(),
                    })
                })
                .collect::<rusqlite::Result<Vec<String>>>()
        })
        .map_err(|e| format!("could not read the Logbook: {e}"))?;

    // A BOM and CRLF line ends, so Excel opens it with the right characters.
    let mut text = String::from("\u{feff}");
    text.push_str(CSV_HEADER);
    text.push_str("\r\n");
    let mut count = 0;
    for row in rows {
        let row = row.map_err(|e| format!("could not read the Logbook: {e}"))?;
        text.push_str(&row.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
        text.push_str("\r\n");
        count += 1;
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    }
    std::fs::write(out, text).map_err(|e| format!("could not write {}: {e}", out.display()))?;
    Ok(count)
}

/// One CSV field. Questions are typed by students, so a question that starts
/// like a spreadsheet formula ("=HYPERLINK(...)") gets a leading ' and is
/// shown as text instead of run.
fn csv_field(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{text}") } else { text.to_string() };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-12 08:00:00 UTC, as milliseconds.
    const T0: u64 = 1_797_062_400_000;

    fn row(log: &Logbook, id: u64) -> (Option<u32>, Option<i64>, Option<String>, i64, Option<i64>, String, i64) {
        log.conn
            .query_row(
                "SELECT task, claimed_ms, claimed_by, released, closed_ms, outcome, projected
                 FROM flares WHERE session_id = ?1 AND id = ?2",
                params![log.session, id as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .unwrap()
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mercusoar-logbook-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_resolved_flare_has_every_time_filled_in() {
        let log = Logbook::open_in_memory(T0).unwrap();
        log.flare_sent(1, 7, Some(3), "loop never ends", T0 + 1_000).unwrap();
        log.claimed(1, "Front", T0 + 31_000).unwrap();
        log.projected(1).unwrap();
        log.projected(1).unwrap();
        log.resolved(1, T0 + 91_000).unwrap();
        let (task, claimed, by, released, closed, outcome, projected) = row(&log, 1);
        assert_eq!(task, Some(3));
        assert_eq!(claimed, Some((T0 + 31_000) as i64));
        assert_eq!(by.as_deref(), Some("Front"));
        assert_eq!(released, 0);
        assert_eq!(closed, Some((T0 + 91_000) as i64));
        assert_eq!(outcome, "resolved");
        assert_eq!(projected, 2);
    }

    #[test]
    fn release_and_cancel_are_recorded() {
        let log = Logbook::open_in_memory(T0).unwrap();
        log.flare_sent(1, 7, None, "", T0).unwrap();
        log.claimed(1, "Front", T0 + 10_000).unwrap();
        log.released(1).unwrap();
        log.claimed(1, "Back", T0 + 20_000).unwrap();
        log.cancelled(1, T0 + 30_000).unwrap();
        let (task, claimed, by, released, closed, outcome, _) = row(&log, 1);
        assert_eq!(task, None);
        // The first claim time stays: that is how long the student waited.
        assert_eq!(claimed, Some((T0 + 10_000) as i64));
        assert_eq!(by.as_deref(), Some("Back"));
        assert_eq!(released, 1);
        assert_eq!(closed, Some((T0 + 30_000) as i64));
        assert_eq!(outcome, "cancelled");
    }

    #[test]
    fn editing_a_question_keeps_the_time_it_was_sent() {
        let log = Logbook::open_in_memory(T0).unwrap();
        log.flare_sent(1, 7, None, "first", T0).unwrap();
        log.flare_sent(1, 7, Some(4), "second", T0 + 50_000).unwrap();
        let (question, sent): (String, i64) = log
            .conn
            .query_row("SELECT question, sent_ms FROM flares", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((question.as_str(), sent), ("second", T0 as i64));
        assert_eq!(row(&log, 1).0, Some(4));
    }

    #[test]
    fn each_hub_session_keeps_its_own_flares() {
        let dir = temp_dir("sessions");
        let db = dir.join("logbook.db");
        let first = Logbook::open(&db, T0).unwrap();
        first.flare_sent(1, 7, None, "monday", T0).unwrap();
        drop(first);
        // The hub restarts: flare ids start at 1 again, nothing is overwritten.
        let second = Logbook::open(&db, T0 + 86_400_000).unwrap();
        second.flare_sent(1, 9, None, "tuesday", T0 + 86_400_000).unwrap();
        let out = dir.join("export.csv");
        assert_eq!(export_file(&db, &out).unwrap(), 2);
        let csv = std::fs::read_to_string(&out).unwrap();
        assert!(csv.contains("monday") && csv.contains("tuesday"));
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_csv_has_the_header_and_one_line_per_flare() {
        let dir = temp_dir("csv");
        let log = Logbook::open_in_memory(T0).unwrap();
        log.flare_sent(1, 7, Some(3), "why, \"this\"?", T0).unwrap();
        log.claimed(1, "Front", T0 + 30_000).unwrap();
        log.projected(1).unwrap();
        log.beam_viewed(1).unwrap();
        log.beam_viewed(1).unwrap();
        log.beam_controlled(1).unwrap();
        log.resolved(1, T0 + 90_000).unwrap();
        log.flare_sent(2, 12, None, "=HYPERLINK(\"x\")", T0 + 5_000).unwrap();
        let out = dir.join("logbook.csv");
        assert_eq!(log.export_csv(&out).unwrap(), 2);

        let csv = std::fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = csv.trim_start_matches('\u{feff}').split("\r\n").filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], CSV_HEADER);
        let first: Vec<&str> = lines[1].split(',').collect();
        assert_eq!(&first[1..4], ["1", "7", "3"]);
        assert!(lines[1].contains("\"why, \"\"this\"\"?\""), "quotes and commas are escaped");
        assert!(lines[1].ends_with(",resolved,30,90,1,2,1"), "got {}", lines[1]);
        // Not claimed or closed yet: those columns stay empty.
        assert!(lines[2].contains(",\"'=HYPERLINK(\"\"x\"\")\","), "formulas are shown as text: {}", lines[2]);
        assert!(lines[2].ends_with(",,open,,,0,0,0"), "got {}", lines[2]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The flares table as v0.2.0 made it, before Beam.
    const V020_SCHEMA: &str = "
        CREATE TABLE sessions (id INTEGER PRIMARY KEY, started_ms INTEGER NOT NULL);
        CREATE TABLE flares (
            session_id INTEGER NOT NULL REFERENCES sessions(id), id INTEGER NOT NULL,
            pc INTEGER NOT NULL, task INTEGER, question TEXT NOT NULL, sent_ms INTEGER NOT NULL,
            claimed_ms INTEGER, claimed_by TEXT, released INTEGER NOT NULL DEFAULT 0, closed_ms INTEGER,
            outcome TEXT NOT NULL DEFAULT 'open' CHECK (outcome IN ('open', 'resolved', 'cancelled')),
            projected INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (session_id, id));
        INSERT INTO sessions (started_ms) VALUES (1797062400000);
        INSERT INTO flares (session_id, id, pc, question, sent_ms) VALUES (1, 1, 7, 'old one', 1797062400000);
    ";

    #[test]
    fn a_logbook_from_v0_2_0_is_exported_and_updated() {
        let dir = temp_dir("v020");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("logbook.db");
        Connection::open(&db).unwrap().execute_batch(V020_SCHEMA).unwrap();

        // Exported as it is (read-only): no screen views back then.
        let out = dir.join("before.csv");
        assert_eq!(export_file(&db, &out).unwrap(), 1);
        assert!(std::fs::read_to_string(&out).unwrap().contains(",old one,"));

        // The hub opens it: the column is added and the old Flare is kept.
        let log = Logbook::open(&db, T0 + 86_400_000).unwrap();
        log.flare_sent(1, 9, None, "new one", T0 + 86_400_000).unwrap();
        log.beam_viewed(1).unwrap();
        assert_eq!(log.beam_views(1), 1);
        drop(log);
        let out = dir.join("after.csv");
        assert_eq!(export_file(&db, &out).unwrap(), 2);
        let csv = std::fs::read_to_string(&out).unwrap();
        assert!(csv.lines().any(|l| l.contains("old one") && l.ends_with(",0,0")));
        assert!(csv.lines().any(|l| l.contains("new one") && l.ends_with(",1,0")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exporting_without_a_logbook_says_where_it_lives() {
        let dir = temp_dir("missing");
        let err = export_file(&dir.join("logbook.db"), &dir.join("out.csv")).unwrap_err();
        assert!(err.contains("hosts the hub"));
    }

    #[test]
    fn csv_fields_are_escaped() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("line\nbreak"), "\"line\nbreak\"");
        assert_eq!(csv_field("-1"), "'-1");
        assert_eq!(csv_field("@cmd"), "'@cmd");
    }
}
