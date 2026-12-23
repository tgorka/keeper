//! The rows of a word, kept from one letter typed to the next: a question
//! that grows by a letter asks for all its other words again, and listing a
//! common one is the most of an answer.

use std::sync::Arc;

use rusqlite::Connection;

use crate::question::Unit;
use crate::store::{Trouble, BM25, BM25_OF_CODE};

/// A word in more rows than this is in too many for `bm25()` to tell them
/// apart, and asking would take longer than the rest of the answer.
const TELLING: usize = 4_000;

/// The words whose rows are kept, and the rows of all of them: 8 MB.
const WORDS: usize = 12;
const ROWS: usize = 500_000;

/// A row that has a word.
pub struct Found {
    pub row: i64,
    /// It has the word itself, not only another form of it.
    pub sure: bool,
    /// It has it whole, not only a word it is the beginning of.
    pub whole: bool,
    /// The word is in the headings over the passage.
    pub heading: bool,
    /// `bm25()` of the two, the greater the better; 0 for a word in too many.
    pub order: f32,
}

/// What one connection listed, as long as nobody writes.
#[derive(Default)]
pub struct Lists {
    version: i64,
    /// By the word as FTS5 is asked for it, the last asked for last.
    held: Vec<(String, Arc<Vec<Found>>)>,
}

impl Lists {
    /// Forgets what a commit since the last question may have changed. To be
    /// called inside the transaction the lists are read in.
    pub fn renew(&mut self, db: &Connection) -> Result<(), Trouble> {
        let version = db
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |row| row.get(0))?;
        if self.version != version {
            self.version = version;
            self.held.clear();
        }
        Ok(())
    }

    /// The rows that have `unit`, in order.
    pub fn list(&mut self, db: &Connection, unit: &Unit) -> Result<Arc<Vec<Found>>, Trouble> {
        let expression = format!(
            "{} {}",
            unit.expression(),
            unit.form_expression().unwrap_or_default()
        );
        if let Some(at) = self.held.iter().position(|(held, _)| *held == expression) {
            let known = self.held.remove(at);
            let list = Arc::clone(&known.1);
            self.held.push(known);
            return Ok(list);
        }
        let list = Arc::new(found(db, unit)?);
        self.held.push((expression, Arc::clone(&list)));
        let mut rows = 0;
        let kept = self.held.iter().rev().take(WORDS).take_while(|(_, list)| {
            rows += list.len();
            rows <= ROWS
        });
        let old = self.held.len() - kept.count();
        self.held.drain(..old);
        Ok(list)
    }
}

/// The rows of notes and names that have `unit`, and those of source code, which
/// has its words in a table of its own.
fn found(db: &Connection, unit: &Unit) -> Result<Vec<Found>, Trouble> {
    let (word, whole) = (&unit.expression(), &unit.whole_expression());
    let forms = &unit.form_expression();
    let ask = Ask {
        table: "words",
        order: BM25,
        word,
        whole: unit.open.then_some(whole),
        forms: forms.as_deref(),
    };
    let mut found = rows_of(db, &ask)?;
    // The list below is a part of this one, in its order.
    if let Some(expression) = forms.clone().or(unit.path_expression()) {
        let mut all = found.iter_mut();
        listed(db, "headings", &expression, |row| {
            if let Some(found) = all.find(|found| found.row == row) {
                found.heading = true;
            }
        })?;
    }
    if unit.letter() {
        return Ok(found);
    }
    let open = unit.is_open_in_code();
    let code = rows_of(
        db,
        &Ask {
            table: "code",
            order: BM25_OF_CODE,
            word: if open { word } else { whole },
            whole: open.then_some(whole),
            // Names have no other forms, and looking for them would be the
            // most of an answer.
            forms: None,
        },
    )?;
    if !code.is_empty() {
        // Two runs that are in order each: merged in one go.
        found.extend(code);
        found.sort_by_key(|found| found.row);
    }
    Ok(found)
}

/// How a word is asked for in one table.
struct Ask<'a> {
    table: &'a str,
    order: &'a str,
    word: &'a str,
    /// With nothing after it, where `word` is a beginning.
    whole: Option<&'a str>,
    forms: Option<&'a str>,
}

fn rows_of(db: &Connection, ask: &Ask<'_>) -> Result<Vec<Found>, Trouble> {
    let mut found = Vec::new();
    listed(db, ask.table, ask.forms.unwrap_or(ask.word), |row| {
        found.push(Found {
            row,
            sure: ask.forms.is_none(),
            whole: false,
            heading: false,
            order: 0.0,
        });
    })?;
    // The lists below are parts of this one, in its order.
    let mut sure = found.len();
    if ask.forms.is_some() {
        sure = 0;
        let mut all = found.iter_mut();
        listed(db, ask.table, ask.word, |row| {
            if let Some(found) = all.find(|found| found.row == row) {
                found.sure = true;
                sure += 1;
            }
        })?;
    }
    if let Some(whole) = ask.whole {
        let mut all = found.iter_mut();
        listed(db, ask.table, whole, |row| {
            if let Some(found) = all.find(|found| found.row == row) {
                found.whole = true;
            }
        })?;
    } else {
        found.iter_mut().for_each(|found| found.whole = found.sure);
    }
    if sure <= TELLING {
        let Ask { table, order, .. } = ask;
        let sql = format!("SELECT rowid, {order} FROM {table} WHERE {table} MATCH ?1");
        let mut statement = db.prepare_cached(&sql)?;
        let mut rows = statement.query([ask.word])?;
        let mut all = found.iter_mut();
        while let Some(row) = rows.next()? {
            let at: i64 = row.get(0)?;
            if let Some(found) = all.find(|found| found.row == at) {
                // FTS5 gives the better the lower.
                found.order = -row.get::<_, f64>(1)? as f32;
            }
        }
    }
    Ok(found)
}

/// The numbers FTS5 lists for `expression` in `table`, in order.
pub fn listed(
    db: &Connection,
    table: &str,
    expression: &str,
    mut each: impl FnMut(i64),
) -> Result<(), Trouble> {
    let sql = format!("SELECT rowid FROM {table} WHERE {table} MATCH ?1");
    let mut statement = db.prepare_cached(&sql)?;
    let mut rows = statement.query([expression])?;
    while let Some(row) = rows.next()? {
        each(row.get(0)?);
    }
    Ok(())
}
