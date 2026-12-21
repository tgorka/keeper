//! Weighted BM25, positive cosine and one-hop graph votes. Stream one file
//! and binding at a time, retaining only scores and matching term counts.
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection};
use unicase::UniCase;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

use super::{
    digest,
    evidence::{Document, Packet, FILES},
    memory::Approved,
    Encoder, DENIED,
};

fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut folded = String::with_capacity(s.len());
    for c in UniCase::new(s)
        .to_folded_case()
        .nfd()
        .filter(|c| !is_combining_mark(*c))
    {
        match c {
            'ł' => folded.push('l'),
            'ø' => folded.push('o'),
            'æ' => folded.push_str("ae"),
            'œ' => folded.push_str("oe"),
            'đ' | 'ð' => folded.push('d'),
            'þ' => folded.push_str("th"),
            _ => folded.push(c),
        }
    }
    folded
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

type Scores = HashMap<String, (f64, usize)>;

fn strongest(scores: &Scores, limit: usize) -> Vec<&str> {
    let mut keys: Vec<_> = scores.keys().map(String::as_str).collect();
    keys.sort_unstable_by(|a, b| scores[*b].0.total_cmp(&scores[*a].0).then_with(|| a.cmp(b)));
    keys.truncate(limit);
    keys
}

fn graph_scores(db: &Connection, terms: &[&str]) -> Result<Scores> {
    let query: HashSet<_> = terms.iter().take(64).copied().collect();
    if query.is_empty() {
        return Ok(Scores::new());
    }
    let mut anchors = Scores::new();
    let mut stmt = db.prepare("SELECT id,title FROM nodes WHERE kind <> 'Tag'")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let title = fold(r.get_ref(1)?.as_str()?);
        let overlap = words(&title)
            .filter(|w| query.contains(w))
            .collect::<HashSet<_>>()
            .len();
        if overlap > 0 {
            anchors.insert(r.get(0)?, (overlap as f64, 0));
        }
    }
    let best = strongest(&anchors, 32);
    let mut adjacent = Scores::new();
    let mut scores = Scores::new();
    let mut edges = db.prepare(
        "SELECT to_id FROM edges WHERE from_id=?1 AND type<>'HAS_TAG'
        UNION ALL SELECT from_id FROM edges WHERE to_id=?1 AND type<>'HAS_TAG'",
    )?;
    for &node in &best {
        let strength = anchors[node].0;
        scores.insert(node.to_owned(), (100.0 + strength, 0));
        let mut peers = edges.query([node])?;
        while let Some(row) = peers.next()? {
            let peer = row.get_ref(0)?.as_str()?;
            if !best.contains(&peer) {
                adjacent.entry(peer.to_owned()).or_insert((strength, 0));
            }
        }
    }
    for node in strongest(&adjacent, 128) {
        scores.insert(node.to_owned(), adjacent[node]);
    }
    Ok(scores)
}

struct Match {
    entry: String,
    ordinal: usize,
    length: usize,
    counts: BTreeMap<usize, usize>,
}

struct Lexical<'a> {
    terms: HashMap<&'a str, usize>,
    prefix: &'a str,
    frequency: Vec<usize>,
    matches: Vec<Match>,
    count: usize,
    total: usize,
}

impl<'a> Lexical<'a> {
    fn new(query: &[&'a str]) -> Self {
        let terms = query
            .iter()
            .copied()
            .enumerate()
            .map(|(i, s)| (s, i))
            .collect();
        Self {
            terms,
            prefix: query.last().copied().unwrap_or_default(),
            frequency: vec![0; query.len()],
            matches: Vec::new(),
            count: 0,
            total: 0,
        }
    }

    fn add(&mut self, entry: &str, ordinal: usize, title: &str, text: &str) {
        if self.terms.is_empty() {
            return;
        }
        let mut counts = BTreeMap::new();
        let mut length = 0;
        for (tokens, weight) in [(title, 4), (text, 1)] {
            for word in words(tokens) {
                length += 1;
                if let Some(&i) = self.terms.get(word) {
                    *counts.entry(i).or_default() += weight;
                }
                if word != self.prefix && word.starts_with(self.prefix) {
                    *counts.entry(self.terms[self.prefix]).or_default() += weight;
                }
            }
        }
        self.count += 1;
        self.total += length;
        if !counts.is_empty() {
            for &i in counts.keys() {
                self.frequency[i] += 1;
            }
            self.matches.push(Match {
                entry: entry.to_owned(),
                ordinal,
                length,
                counts,
            });
        }
    }

    fn scores(self) -> Scores {
        let mut scores = Scores::new();
        if self.matches.is_empty() {
            return scores;
        }
        let avg = self.total as f64 / self.count as f64;
        let idf: Vec<_> = self
            .frequency
            .iter()
            .map(|&n| {
                (((self.count - n) as f64 + 0.5) / (n as f64 + 0.5))
                    .ln()
                    .max(1e-6)
            })
            .collect();
        let full = self
            .matches
            .iter()
            .any(|m| m.counts.len() == self.terms.len());
        for m in self.matches {
            if full && m.counts.len() != self.terms.len() {
                continue;
            }
            let k = 1.2 * (0.25 + 0.75 * m.length as f64 / avg);
            let score = m
                .counts
                .iter()
                .map(|(&i, &n)| idf[i] * n as f64 * 2.2 / (n as f64 + k))
                .sum::<f64>();
            let best = scores.entry(m.entry).or_default();
            if score > best.0 {
                *best = (score, m.ordinal);
            }
        }
        scores
    }
}

const DIM: usize = 384;
fn norm(vector: &[f32]) -> Result<f64> {
    ensure!(vector.len() == DIM, DENIED);
    let norm = vector
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum::<f64>()
        .sqrt();
    ensure!((norm - 1.0).abs() <= 0.0001, DENIED);
    Ok(norm)
}

fn cosine(payload: &[u8], key: &str, query: Option<&(Vec<f32>, f64)>) -> Result<f64> {
    ensure!(payload.len() == DIM * 4 && digest(payload) == key, DENIED);
    let mut vector = [0.0; DIM];
    for (v, bytes) in vector.iter_mut().zip(payload.as_chunks::<4>().0) {
        *v = f32::from_le_bytes(*bytes);
    }
    let length = norm(&vector)?;
    let Some((q, qn)) = query else {
        return Ok(0.0);
    };
    let dot = vector
        .iter()
        .zip(q)
        .map(|(&x, &y)| f64::from(x) * f64::from(y))
        .sum::<f64>();
    Ok(dot / (length * qn))
}

pub(super) struct Hit {
    pub entry: String,
    pub ordinal: usize,
    pub reasons: Vec<&'static str>,
}

fn fuse(lexical: Scores, semantic: Scores, linked: Scores) -> Vec<Hit> {
    let mut votes = Scores::new();
    let mut reasons: HashMap<&str, Vec<_>> = HashMap::new();
    for (reason, scores, limit) in [
        ("lexical", &lexical, 1000),
        ("semantic", &semantic, 50),
        ("graph", &linked, 1000),
    ] {
        for (position, key) in strongest(scores, limit).into_iter().enumerate() {
            let vote = votes.entry(key.to_owned()).or_default();
            vote.0 += 1.0 / (61 + position) as f64;
            if vote.1 == 0 {
                vote.1 = scores[key].1;
            }
            reasons.entry(key).or_default().push(reason);
        }
    }
    strongest(&votes, votes.len())
        .into_iter()
        .map(|entry| Hit {
            entry: entry.to_owned(),
            ordinal: votes[entry].1,
            reasons: reasons[entry].clone(),
        })
        .collect()
}

pub(super) fn rank(
    db: &Connection,
    query: &str,
    encode: &mut Encoder<'_>,
    packet: &mut Packet<'_>,
    approved: &mut Approved,
) -> Result<Vec<Hit>> {
    let vector = match encode(query) {
        Ok(v) => {
            let n = norm(&v)?;
            Some((v, n))
        }
        Err(_) => {
            packet.omit("query_encoder");
            None
        }
    };
    let folded = fold(query);
    let terms: Vec<_> = words(&folded).collect();
    let graph = graph_scores(db, &terms)?;
    let mut lexical = Lexical::new(&terms);
    let mut semantic = Scores::new();
    let mut linked = Scores::new();
    let mut files = db.prepare(&format!("{FILES} ORDER BY entry_id"))?;
    let mut bindings = db.prepare("SELECT b.ordinal,b.byte_start,b.byte_end,b.input_digest,b.vector_digest,v.payload
        FROM bindings b LEFT JOIN vectors v ON v.vector_digest=b.vector_digest WHERE b.entry_id=? ORDER BY b.ordinal")?;
    let mut rows = files.query([])?;
    while let Some(row) = rows.next()? {
        let doc = Document::checked(row)?;
        approved.check(&doc)?;
        if let Some(score) = doc.node.as_ref().and_then(|id| graph.get(id)) {
            linked.insert(doc.entry.clone(), *score);
        }
        let title = fold(&doc.title);
        lexical.add(&doc.entry, 0, &title, &title);
        let mut spans = bindings.query(params![doc.entry])?;
        let mut covered = 0;
        let mut ordinal = 0;
        let mut seen = HashMap::new();
        let mut best = (0.0, 0);
        while let Some(r) = spans.next()? {
            ordinal += 1;
            let start = r.get::<_, u32>(1)? as usize;
            let end = r.get::<_, u32>(2)? as usize;
            ensure!(
                r.get::<_, u32>(0)? as usize == ordinal && start <= covered && end > covered,
                DENIED
            );
            let span = doc.text.get(start..end).context(DENIED)?;
            covered = end;
            if !terms.is_empty() {
                lexical.add(&doc.entry, ordinal, &title, &fold(span));
            }
            // Heading-qualified input digests are verified at replication. The
            // mirror retains their pins, not a second copy of heading text.
            let source = r.get_ref(3)?.as_str()?;
            let key = r.get_ref(4)?.as_str()?;
            ensure!(
                source.len() == 64
                    && source
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                DENIED
            );
            ensure!(
                seen.entry(source.to_owned())
                    .or_insert_with(|| key.to_owned())
                    == key,
                DENIED
            );
            let Some(payload) = r.get_ref(5)?.as_blob_or_null()? else {
                packet.omit("missing_vectors");
                continue;
            };
            let score = cosine(payload, key, vector.as_ref())?;
            if score > best.0 {
                best = (score, ordinal);
            }
        }
        ensure!(covered == doc.text.len(), DENIED);
        if best.0 > 0.0 {
            semantic.insert(doc.entry, best);
        }
    }
    Ok(fuse(lexical.scores(), semantic, linked))
}
