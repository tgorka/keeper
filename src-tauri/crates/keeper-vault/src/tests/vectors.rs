//! `tests/vectors.json`: fixed inputs and every value made from them, named in
//! the format's own words. A program that shares no code with this crate makes
//! the same file from the specification.
//!
//! `KEEPER_VAULT_WRITE_VECTORS=1` writes it anew (then format it with Biome). A
//! value that changes is a change of the format.

use std::fmt::Write;
use std::path::Path;

use data_encoding::HEXLOWER;
use serde_json::{json, Value};

use super::envelope_rules::{point, DOUBLE, POINT};
use super::{entry, recovery, Given};
use crate::bytes::joined;
use crate::envelope::{self, Header, Slot, SlotHead, SlotId};
use crate::keys;
use crate::latch::Latch;
use crate::pair::{start, Directory, Found, Marker, PairWrite, Phase};
use crate::policy::{judge, Limits, Policy, Times, UtcMs, Wish};
use crate::secret::Secret;
use crate::vault::Vault;
use crate::{Envelope, FolderId, Grant, GrantKey, Kind, Name, Platform, Purpose};

const ABOUT: [&str; 7] = [
    "Test vectors of keeper's vault format 1. Every key in here is made up and protects nothing.",
    "Made by the crate keeper-vault (src/tests/vectors.rs). 'paragraph' is the paragraph of the specification, 'name' the value in its words, 'of' the example it belongs to.",
    "The rows with 'given' true are the fixed inputs; all others follow from them.",
    "Fixed inputs are one byte repeated, so that each can be known by sight: I = 01*16, J = 02*16, K = 03*32, P = 04*32, R = 05*32, Android's H = 06*32, a second P = 07*32.",
    "Slot ids, salts and nonces: 11, 12, 13 for P; 21, 22, 23 for R; 31, 32, 33 for H; 41, 42, 43 for the second P.",
    "Apple's points are the generator G of P-256 and 2*G: the private keys are 1 and 2, and Z is the x-coordinate of 2*G.",
    "'hex' is lower-case hexadecimal, 'text' the characters themselves, 'number' an integer.",
];

const HEADER: Header = Header {
    installation: [1; 16],
    root: [2; 16],
    generation: 1,
};
const FOLDER: FolderId = FolderId([0x71; 16]);
const HOUR_NS: u64 = 3_600_000_000_000;

fn root() -> Secret {
    Secret::copied(&[3; 32])
}

/// The rows of the file, one a line.
struct Rows {
    of: &'static str,
    lines: Vec<String>,
}

impl Rows {
    fn row(&mut self, paragraph: &str, name: &str, given: bool, value: (&str, Value)) {
        let mut line = String::new();
        let quoted = |text: &str| Value::from(text).to_string();
        write!(
            line,
            "{{ \"paragraph\": {}, \"of\": {}, \"name\": {}, ",
            quoted(paragraph),
            quoted(self.of),
            quoted(name)
        )
        .unwrap();
        if given {
            line.push_str("\"given\": true, ");
        }
        write!(line, "{}: {} }}", quoted(value.0), value.1).unwrap();
        self.lines.push(line);
    }

    fn given(&mut self, paragraph: &str, name: &str, bytes: &[u8]) {
        self.row(paragraph, name, true, ("hex", hex(bytes)));
    }

    fn given_number(&mut self, paragraph: &str, name: &str, number: u64) {
        self.row(paragraph, name, true, ("number", number.into()));
    }

    fn given_text(&mut self, paragraph: &str, name: &str, text: &str) {
        self.row(paragraph, name, true, ("text", text.into()));
    }

    fn hex(&mut self, paragraph: &str, name: &str, bytes: &[u8]) {
        self.row(paragraph, name, false, ("hex", hex(bytes)));
    }

    fn text(&mut self, paragraph: &str, name: &str, text: &str) {
        self.row(paragraph, name, false, ("text", text.into()));
    }
}

fn hex(bytes: &[u8]) -> Value {
    HEXLOWER.encode(bytes).into()
}

/// One way in of an example.
struct Way {
    kind: Kind,
    name: &'static str,
    secret: Secret,
    /// The bytes that id, salt and nonce are made of.
    marks: [u8; 3],
    descriptor: Vec<u8>,
}

fn way(kind: Kind, name: &'static str, secret: u8, marks: [u8; 3]) -> Way {
    Way {
        kind,
        name,
        secret: Secret::copied(&[secret; 32]),
        marks,
        descriptor: Vec::new(),
    }
}

fn entry_way() -> Way {
    way(Kind::Entry, "P", 4, [0x11, 0x12, 0x13])
}

fn recovery_way() -> Way {
    way(Kind::Recovery, "R", 5, [0x21, 0x22, 0x23])
}

fn head(way: &Way) -> SlotHead {
    SlotHead {
        kind: way.kind,
        id: SlotId([way.marks[0]; 16]),
        salt: [way.marks[1]; 32],
    }
}

/// One envelope with every value on the way to it, and its latch.
fn envelope_rows(rows: &mut Rows, platform: Platform, ways: &[Way], seq: u64, policy: &Policy) {
    let header = HEADER.bytes();
    let mut slots = Vec::new();
    for way in ways {
        let name = way.name;
        let head = head(way);
        if way.kind != Kind::Hardware || platform == Platform::Android {
            rows.given(
                "4",
                &format!("{name}, the 32 bytes X of this way in"),
                way.secret.expose(),
            );
        }
        rows.given("11", &format!("slot_id of {name}"), &head.id.0);
        rows.given("11", &format!("salt of {name}"), &head.salt);
        rows.given("11", &format!("nonce of {name}"), &[way.marks[2]; 24]);
        rows.hex("11", &format!("U of {name}"), &head.bytes());
        rows.hex("15", &format!("descriptor of {name}"), &way.descriptor);
        let slot = Slot::wrap(
            &HEADER,
            head,
            way.descriptor.clone(),
            &way.secret,
            &root(),
            &mut Given(vec![way.marks[2]; 24]),
        )
        .unwrap();
        let bytes = slot.bytes().unwrap();
        let clear = &bytes[..bytes.len() - 48];
        rows.hex("11", &format!("A of {name}"), clear);
        rows.hex(
            "12",
            &format!("KEK of {name} = D(salt, X, \"wrap\", B, A)"),
            slot.wrapping_key(&HEADER, &way.secret).unwrap().expose(),
        );
        rows.hex(
            "12",
            &format!("F(B, A) of {name}, the associated data of its wrap"),
            &joined(&[&header, clear]).unwrap(),
        );
        rows.hex(
            "12",
            &format!("wrapped_K | tag of {name}"),
            &bytes[clear.len()..],
        );
        rows.hex("11", &format!("slot of {name}"), &bytes);
        slots.push(slot);
    }
    policy_rows(rows, policy);
    rows.given_number("17", "seq", seq);
    let envelope = Envelope::make(platform, HEADER, &slots, seq, policy, &root()).unwrap();
    let whole = envelope.bytes();
    let (body, mac) = whole.split_at(whole.len() - 32);
    rows.hex("17", "M = seq | L(policy)", &body[body.len() - 68..]);
    rows.hex(
        "13",
        "mac = MAC(DK(\"manifest\"), every byte of E before mac)",
        mac,
    );
    rows.hex("9", "E", whole);
    for way in ways {
        let opened = slots
            .iter()
            .filter_map(|slot| slot.unwrap(&HEADER, &way.secret));
        assert_eq!(opened.count(), 1);
    }
    let latch = Latch::make(&root(), &HEADER, seq).unwrap();
    rows.hex(
        "20",
        "MAC(DK(\"latch\"), all before) of the latch",
        &latch[latch.len() - 32..],
    );
    rows.hex("20", "latch", &latch);
}

fn policy_rows(rows: &mut Rows, policy: &Policy) {
    for (name, number) in [
        ("rev", policy.rev),
        ("idle", policy.limits.idle_s.into()),
        ("hard", policy.limits.hard_s.into()),
        ("wish", policy.wish),
        ("lock_seen_ms", policy.lock_seen_ms),
    ] {
        rows.given_number("18", &format!("{name} of the policy"), number);
    }
    rows.given("18", "enrolment of the policy", &policy.enrolment);
    rows.given_number("18", "cut of the policy", policy.cut);
    rows.hex("18", "policy", &policy.bytes());
}

fn text_rows(rows: &mut Rows) {
    for (of, byte) in [
        ("text of 04*32 and 05*32", [4, 5]),
        ("text of ff*32", [0xff; 2]),
    ] {
        rows.of = of;
        let (entry, recovery) = (entry(byte[0]), recovery(byte[1]));
        rows.given("4", "P", entry.0.expose());
        rows.text("5", "P as text", &entry.text());
        rows.given("4", "R", recovery.0.expose());
        rows.hex("5", "SHA256(R)[0..4], the sum", recovery.sum().as_slice());
        rows.text("5", "R as text, not grouped", &recovery.ungrouped());
        rows.text("5", "R as text, in groups of five", &recovery.text());
    }
}

fn envelope_examples(rows: &mut Rows) {
    rows.of = "every example below";
    rows.given("7", "I, installation", &HEADER.installation);
    rows.given("7", "J, root id", &HEADER.root);
    rows.given_number("7", "g, root generation", HEADER.generation);
    rows.given("4", "K", root().expose());
    rows.hex("7", "B", &HEADER.bytes());
    rows.hex("8", "I | J, the salt of every key below K", &HEADER.salt());

    rows.of = "envelope {P, R}, new, on Linux";
    let ways = [entry_way(), recovery_way()];
    envelope_rows(rows, Platform::Linux, &ways, 1, &Policy::FIRST);

    rows.of = "envelope {P, P, R}, a password entry being changed, on Linux";
    let second = way(Kind::Entry, "the second P", 7, [0x41, 0x42, 0x43]);
    let ways = [entry_way(), second, recovery_way()];
    let mut policy = Policy {
        rev: 5,
        limits: Limits {
            idle_s: 600,
            hard_s: 86_400,
        },
        wish: 9,
        lock_seen_ms: 1_766_700_000_000,
        enrolment: [0x91; 16],
        cut: 2,
    };
    envelope_rows(rows, Platform::Linux, &ways, 2, &policy);

    rows.of = "envelope {P, H, R} on Android";
    let mut hardware = way(Kind::Hardware, "H", 6, [0x31, 0x32, 0x33]);
    rows.given("15", "iv of the Android descriptor", &[0x34; 12]);
    rows.given(
        "15",
        "sealed_H of the Android descriptor (made up: no hardware sealed it)",
        &[0x35; 32],
    );
    rows.given("15", "tag of the Android descriptor (made up)", &[0x36; 16]);
    hardware.descriptor = super::envelope_rules::android();
    rows.hex(
        "15",
        "F(B, U) of H, the associated data of Android's AES-256-GCM",
        &joined(&[&HEADER.bytes(), &head(&hardware).bytes()]).unwrap(),
    );
    policy.cut = 0;
    let ways = [entry_way(), hardware, recovery_way()];
    envelope_rows(rows, Platform::Android, &ways, 3, &policy);
    let envelope = Envelope::make(
        Platform::Android,
        HEADER,
        &ways.map(|way| wrapped(&way)),
        3,
        &policy,
        &root(),
    );
    rows.text("16", "alias of H", &envelope.unwrap().aliases()[0]);

    rows.of = "envelope {P, H, R} on an iPhone";
    let mut hardware = way(Kind::Hardware, "H", 0, [0x31, 0x32, 0x33]);
    hardware.descriptor = super::envelope_rules::apple();
    rows.given("15", "device_public of the Apple descriptor", &point(POINT));
    rows.given("15", "peer_public of the Apple descriptor", &point(DOUBLE));
    let shared: [u8; 32] = point(DOUBLE)[1..33].try_into().unwrap();
    rows.given("41", "Z, the shared secret", &shared);
    let salt = head(&hardware);
    hardware.secret = crate::crypto::derive(
        &salt.salt,
        &Secret::copied(&shared),
        "apple",
        &[&HEADER.bytes(), &salt.bytes(), &hardware.descriptor],
    )
    .unwrap();
    rows.hex(
        "15",
        "H = D(salt, Z, \"apple\", B, U, descriptor)",
        hardware.secret.expose(),
    );
    let ways = [entry_way(), hardware, recovery_way()];
    envelope_rows(rows, Platform::Ios, &ways, 4, &policy);
}

fn wrapped(way: &Way) -> Slot {
    Slot::wrap(
        &HEADER,
        head(way),
        way.descriptor.clone(),
        &way.secret,
        &root(),
        &mut Given(vec![way.marks[2]; 24]),
    )
    .unwrap()
}

fn vault() -> Vault {
    let slots = [entry_way(), recovery_way()].map(|way| wrapped(&way));
    let envelope = Envelope::make(Platform::Linux, HEADER, &slots, 1, &Policy::FIRST, &root());
    Vault {
        platform: Platform::Linux,
        envelope: envelope.unwrap(),
        root: root(),
        latch_due: false,
        unwritten: None,
    }
}

const PURPOSES: [Purpose; 7] = [
    Purpose::Queue,
    Purpose::Plan,
    Purpose::Draft,
    Purpose::Settings,
    Purpose::State,
    Purpose::Pair,
    Purpose::CutDrives,
];

fn key_rows(rows: &mut Rows) {
    rows.of = "keys below K";
    let vault = vault();
    let below = |label: &str, rest: &[&[u8]]| keys::below(&root(), &HEADER, label, rest).unwrap();
    let manifest = envelope::manifest_key(&root(), &HEADER).unwrap();
    rows.hex("24", "DK(\"manifest\")", manifest.expose());
    rows.hex("24", "DK(\"latch\")", below("latch", &[]).expose());
    rows.hex(
        "24",
        "DK(\"journal\")",
        vault.journal_key().unwrap().0.expose(),
    );
    let database = vault.database_key().unwrap();
    rows.hex("24", "DK(\"db\")", database.0.expose());
    rows.text("24", "SQLCipher's raw key", &database.raw());
    for purpose in PURPOSES {
        let word = purpose.word();
        let key = vault.sealing_key(purpose).unwrap();
        rows.hex("24", &format!("DK(\"seal\", \"{word}\")"), key.key.expose());
    }
    rows.given("23", "folder_id", &FOLDER.0);
    let password = vault.folder_password(FOLDER).unwrap();
    rows.hex("24", "DK(\"folder\", folder_id)", password.0.expose());
    rows.text(
        "24",
        "gocryptfs' password, base64url without padding and one LF",
        &password.line(),
    );
    let pair = vault.pair_key(FOLDER).unwrap();
    rows.hex("24", "DK(\"pair\", folder_id)", pair.key.expose());
    let names = vault.cache_name_key().unwrap();
    rows.hex("24", "DK(\"cache-name\")", names.0.expose());
    let store = "wire/state.db";
    rows.given_text("24", "store name", store);
    rows.hex(
        "24",
        "DK(\"sqlcipher-salt\", store name)",
        below("sqlcipher-salt", &[store.as_bytes()]).expose(),
    );
    let salt = vault.sqlcipher_salt(Name::new(store).unwrap()).unwrap();
    rows.hex("53", "SQLCipher's salt, the first 16 bytes", &salt.bytes());
}

fn sealed_rows(rows: &mut Rows) {
    let vault = vault();
    let examples = [
        (
            "sealed file",
            Purpose::State,
            "wire/devices.json",
            &b"{\"devices\":2}"[..],
            0x81,
        ),
        (
            "sealed file without content",
            Purpose::Draft,
            "room/żółć",
            b"",
            0x82,
        ),
    ];
    for (of, purpose, name, content, mark) in examples {
        rows.of = of;
        rows.given_text("26", "purpose", purpose.word());
        rows.given_text("26", "name", name);
        rows.given("25", "nonce", &[mark; 24]);
        rows.given("25", "plain", content);
        sealed_file(rows, &vault, purpose, name, content, mark);
    }
}

fn sealed_file(
    rows: &mut Rows,
    vault: &Vault,
    purpose: Purpose,
    name: &str,
    content: &[u8],
    mark: u8,
) {
    let key = vault.sealing_key(purpose).unwrap();
    let nonce = &mut Given(vec![mark; 24]);
    let file = key.seal(Name::new(name).unwrap(), content, nonce).unwrap();
    let head = &file[..73];
    rows.hex("25", "T", head);
    rows.hex(
        "25",
        "F(T, name), the associated data",
        &joined(&[head, name.as_bytes()]).unwrap(),
    );
    rows.hex(
        "25",
        "file = T | AE(DK(\"seal\", purpose), nonce, F(T, name), plain)",
        &file,
    );
}

fn grant_rows(rows: &mut Rows) {
    rows.of = "grant";
    let grant = Grant {
        boot: [0x61; 16],
        slot: SlotId([0x31; 16]),
        issued_ns: HOUR_NS,
        deadline_ns: 73 * HOUR_NS,
    };
    rows.given("51", "k, the hardware's key for grants", &[0x62; 32]);
    rows.given("22", "boot", &grant.boot);
    rows.given("22", "slot_id", &grant.slot.0);
    rows.given_number("22", "issued_ns", grant.issued_ns);
    rows.given_number("22", "deadline_ns", grant.deadline_ns);
    let bytes = grant.seal(&GrantKey::new(&[0x62; 32])).unwrap();
    rows.hex("51", "body", &bytes[..48]);
    rows.hex("51", "MAC(k, body)", &bytes[48..]);
    rows.hex("51", "grant = body | MAC(k, body)", &bytes);
}

fn pair_rows(rows: &mut Rows) {
    let vault = vault();
    rows.of = "pair, day 6";
    rows.given("23", "folder_id", &FOLDER.0);
    rows.given_number("23", "day", 6);
    let marker = vault.pair_key(FOLDER).unwrap().marker(6).unwrap();
    rows.hex(
        "23",
        "MAC(DK(\"pair\", folder_id), all before) of the marker",
        &marker[marker.len() - 32..],
    );
    rows.hex("23", "F, the marker of the closed folder", &marker);
    let phases = [
        ("D = sealed(5)", Phase::Sealed { day: 5 }, 0x83),
        ("D = advancing(5, 6)", Phase::Advancing { from: 5 }, 0x84),
        ("D = open(6)", Phase::Open { day: 6 }, 0x85),
    ];
    for (of, phase, mark) in phases {
        rows.of = of;
        let half = Directory {
            header: HEADER,
            folder: FOLDER,
            phase,
        };
        let content = half.bytes().unwrap();
        rows.hex("57", "folder_id | phase | from | to", &content);
        rows.given("25", "nonce", &[mark; 24]);
        sealed_file(rows, &vault, Purpose::Pair, "pair", &content, mark);
    }
}

fn phase_words(phase: Phase) -> String {
    match phase {
        Phase::Sealed { day } => format!("sealed({day})"),
        Phase::Advancing { from } => format!("advancing({from}, {})", from + 1),
        Phase::Open { day } => format!("open({day})"),
    }
}

/// The table of paragraph 59, at day 5.
fn pair_table(lines: &mut Vec<String>) {
    let phases = [
        Phase::Sealed { day: 5 },
        Phase::Open { day: 5 },
        Phase::Advancing { from: 5 },
    ];
    for phase in phases {
        for day in 4..=7 {
            let directory = Directory {
                header: HEADER,
                folder: FOLDER,
                phase,
            };
            let marker = Marker {
                header: HEADER,
                folder: FOLDER,
                day,
            };
            // What was found is synced first; that writes nothing new.
            let words = |write: &PairWrite| match write {
                PairWrite::Settle => None,
                PairWrite::Directory(directory) => {
                    Some(format!("D = {}", phase_words(directory.phase)))
                }
                PairWrite::Marker(day) => Some(format!("F = {day}")),
            };
            let (answer, clean, writes) =
                match start(&Found::opens(directory), &Found::opens(marker)) {
                    Ok(start) => {
                        let writes: Vec<_> = start.steps.0.iter().filter_map(words).collect();
                        ("open", json!(start.clean), json!(writes))
                    }
                    Err(_) => ("refuse", Value::Null, json!([])),
                };
            lines.push(format!(
                "{{ \"paragraph\": \"59\", \"D\": {}, \"F\": {day}, \"answer\": \"{answer}\", \"clean\": {clean}, \"writes\": {writes} }}",
                json!(phase_words(phase)),
            ));
        }
    }
}

/// One case of `judge`, and the policy after it.
fn judge_row(
    lines: &mut Vec<String>,
    paragraph: &str,
    name: &str,
    policy: &Policy,
    wish: Option<Wish>,
    now_ms: u64,
) -> Policy {
    let times = Times {
        now_ms: UtcMs(now_ms),
        last_unlock_ms: UtcMs(5_000_000),
    };
    let verdict = judge(policy, wish.as_ref(), times);
    let asked = wish.map(|wish| {
        json!({ "rev": wish.rev, "idle": wish.idle_s, "hard": wish.hard_s, "lock_ms": wish.lock_ms.map(|at| at.0) })
    });
    let next = verdict.next().map(|next| HEXLOWER.encode(&next.bytes()));
    let question = verdict.question().map(|question| {
        let next = verdict.next().unwrap();
        let (from, to) = (question.from(), question.to());
        json!({
            "policy_rev": next.rev,
            "wish_rev": next.wish,
            "idle": (to.idle_s != from.idle_s).then_some(to.idle_s),
            "hard": (to.hard_s != from.hard_s).then_some(to.hard_s),
        })
    });
    lines.push(format!(
        "{{ \"paragraph\": {}, \"name\": {}, \"policy\": {}, \"now_ms\": {}, \"last_unlock_ms\": {}, \"wish\": {}, \"next policy\": {}, \"locks\": {}, \"question\": {} }}",
        json!(paragraph),
        json!(name),
        hex(&policy.bytes()),
        times.now_ms.0,
        times.last_unlock_ms.0,
        json!(asked),
        json!(next),
        verdict.locks(),
        json!(question),
    ));
    verdict.next().copied().unwrap_or(*policy)
}

/// What `judge` answers, at 10,000 seconds, after an unlock at 5,000.
fn judge_table(lines: &mut Vec<String>) {
    let mut policy = Policy::FIRST;
    policy.wish = 3;
    policy.lock_seen_ms = 6_000_000;
    let now_ms = 10_000_000;
    let wish = |rev, idle_s, hard_s, lock_ms: Option<u64>| Wish {
        rev,
        idle_s,
        hard_s,
        lock_ms: lock_ms.map(UtcMs),
    };
    let lock = |rev, at| wish(rev, None, None, Some(at));
    let far = wish(4, Some(600), None, Some(10_300_001));
    let cases = [
        ("a deleted wish", None),
        (
            "an old wish",
            Some(wish(3, Some(60), None, Some(9_000_000))),
        ),
        (
            "a wish out of its bounds",
            Some(wish(4, Some(59), Some(3_600), Some(9_000_000))),
        ),
        ("a wish without a field", Some(wish(4, None, None, None))),
        (
            "tighter fields act at once",
            Some(wish(4, Some(60), Some(3_600), None)),
        ),
        (
            "a looser field asks",
            Some(wish(4, Some(3_600), None, None)),
        ),
        (
            "one acts, one asks",
            Some(wish(4, Some(3_600), Some(3_600), None)),
        ),
        ("a lock", Some(lock(4, 9_000_000))),
        ("a lock 300 s ahead", Some(lock(4, 10_300_000))),
        ("a lock further ahead", Some(far)),
        ("a lock seen before", Some(lock(4, 6_000_000))),
        ("a lock before the last unlock", Some(lock(4, 4_000_000))),
    ];
    for (name, wish) in cases {
        judge_row(lines, "44 to 46, 64, 68", name, &policy, wish, now_ms);
    }

    // A wish that would switch off all later ones, and an honest lock after it.
    let hostile = [
        ("a step at the limit", 1_000_003),
        ("a step one above the limit", 1_000_004),
        ("the greatest rev", u64::MAX),
    ];
    for (name, rev) in hostile {
        let hostile = Some(wish(rev, Some(60), None, None));
        let after = judge_row(lines, "67", name, &policy, hostile, now_ms);
        let honest = Some(lock(after.wish + 1, 9_000_000));
        let name = format!("an honest lock after {name}");
        judge_row(lines, "67", &name, &after, honest, now_ms);
    }
    let after = judge_row(
        lines,
        "68",
        "a lock too far ahead",
        &policy,
        Some(far),
        now_ms,
    );
    let honest = Some(lock(5, 9_000_000));
    let name = "an honest lock after a lock too far ahead";
    judge_row(lines, "68", name, &after, honest, now_ms);
    let name = "the lock too far ahead, when its time has come";
    judge_row(lines, "68", name, &after, Some(far), 10_300_001);
}

fn file() -> String {
    let mut rows = Rows {
        of: "",
        lines: Vec::new(),
    };
    text_rows(&mut rows);
    envelope_examples(&mut rows);
    key_rows(&mut rows);
    sealed_rows(&mut rows);
    grant_rows(&mut rows);
    pair_rows(&mut rows);
    let (mut pair, mut judged) = (Vec::new(), Vec::new());
    pair_table(&mut pair);
    judge_table(&mut judged);

    let list = |lines: &[String]| {
        let lines: Vec<_> = lines.iter().map(|line| format!("    {line}")).collect();
        format!("[\n{}\n  ]", lines.join(",\n"))
    };
    let about: Vec<_> = ABOUT.iter().map(|line| json!(line).to_string()).collect();
    format!(
        "{{\n  \"about\": {},\n  \"values\": {},\n  \"pair\": {},\n  \"judge\": {}\n}}\n",
        list(&about),
        list(&rows.lines),
        list(&pair),
        list(&judged)
    )
}

#[test]
fn the_vectors_are_as_they_were() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors.json");
    let written = file();
    let made: Value = serde_json::from_str(&written).unwrap();
    assert!(made["values"].as_array().unwrap().len() > 100);
    if std::env::var_os("KEEPER_VAULT_WRITE_VECTORS").is_some() {
        std::fs::write(&path, &written).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    // Value by value first, so that a difference names its row.
    for section in ["values", "pair", "judge"] {
        let rows = |file: &Value| file[section].as_array().unwrap().clone();
        for (kept, made) in rows(&kept).iter().zip(&rows(&made)) {
            assert_eq!(kept, made);
        }
    }
    assert_eq!(kept, made);
}
