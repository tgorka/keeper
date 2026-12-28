//! The most keeper takes from T3 and its command line, every cap in one
//! place. What is above one is refused, or its connection closed: nothing is
//! cut and read as whole.

use std::time::Duration;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// The runtime file.
pub(crate) const RUNTIME_FILE: usize = 64 * KIB;
/// What one run of a command line prints; the longest is the session list.
pub(crate) const COMMAND_OUTPUT: usize = 4 * MIB;
/// The head of an HTTP answer or of a socket's upgrade.
pub(crate) const HEAD: usize = 64 * KIB;
/// A small HTTP body: the environment document, the session, a refusal.
pub(crate) const SMALL_BODY: usize = MIB;
/// The pages of one linked machine's list, and the rows kept of them: T3 ends a
/// page at 30,000 bytes, some 36 rows.
pub(crate) const LINKED_PAGES: u32 = 12;
pub(crate) const LINKED_ROWS: usize = 400;
/// The most characters of what a linked machine calls a conversation, a
/// project, a group or itself: its text is another machine's.
pub(crate) const LINKED_TEXT: usize = 300;
/// And of a status it names: T3's longest has eleven.
pub(crate) const LINKED_STATUS: usize = 32;
/// A large one: a shell, or a transcript. T3 sends a transcript of up to
/// 50 MiB (protocol note §3); the rest is what it is wrapped in.
pub(crate) const LARGE_BODY: usize = 64 * MIB;
/// One socket message, however many frames it comes in: an archived shell is
/// the longest.
pub(crate) const MESSAGE: usize = 64 * MIB;
/// The messages of one connection its reader has not taken yet, and their
/// bytes: at either the connection is closed, and a watch resumes from its
/// cursor.
pub(crate) const WAITING_MESSAGES: usize = 1024;
pub(crate) const WAITING_BYTES: usize = MESSAGE;
/// The messages of one connection not sent yet, and the bytes of them the
/// socket holds.
pub(crate) const UNSENT_MESSAGES: usize = 16;
pub(crate) const UNSENT_BYTES: usize = MIB;

/// Maximum wall-clock time for a one-shot neighbour snapshot read (Story 3.3).
pub(crate) const NEIGHBOUR_DEADLINE: Duration = Duration::from_secs(10);
/// Most recent `visibleTurnItems` inspected from one opening snapshot.
pub(crate) const NEIGHBOUR_VISIBLE_ITEMS: usize = 512;
/// Most `checkpoints` indexed from one opening snapshot.
pub(crate) const NEIGHBOUR_CHECKPOINTS: usize = 128;
/// Most `checkpointScopes` indexed from one opening snapshot.
pub(crate) const NEIGHBOUR_CHECKPOINT_SCOPES: usize = 128;
/// Most checkpoint file candidates returned from one opening snapshot.
pub(crate) const NEIGHBOUR_CHECKPOINT_FILES: usize = 128;
/// Most explicit pull-request records returned from one opening snapshot.
pub(crate) const NEIGHBOUR_PULLS: usize = 32;
/// Most candidate `keeper://d/…` tokens returned from one opening snapshot.
pub(crate) const NEIGHBOUR_NOTE_TOKENS: usize = 32;
/// Most UTF-8 bytes allowed for a single path, link, host, repository or token.
pub(crate) const NEIGHBOUR_VALUE_BYTES: usize = 1024;
/// Most `/`-separated path segments allowed in a path or link.
pub(crate) const NEIGHBOUR_PATH_SEGMENTS: usize = 64;
/// Most UTF-8 bytes inspected from a single user message.
pub(crate) const NEIGHBOUR_USER_MESSAGE_BYTES: usize = 16 * KIB;
/// Most cumulative UTF-8 bytes inspected across user messages in one snapshot.
pub(crate) const NEIGHBOUR_USER_MESSAGES_TOTAL_BYTES: usize = 128 * KIB;
/// Most UTF-8 bytes of a user message looked at for the subject on its line 1:
/// a title of 480 and a link of 1,024 end well before.
pub(crate) const NEIGHBOUR_SUBJECT_LINE_BYTES: usize = 2 * KIB;
