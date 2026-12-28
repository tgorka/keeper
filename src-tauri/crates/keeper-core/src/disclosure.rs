//! What a phone or tablet build says it does differently: the "On this
//! iPhone" / "On this tablet" list in Settings → About (Story 13.7; Epic 66,
//! AD-204; Epic 98, story 98.3 #4, codemap Q12 (b)).
//!
//! The lines are composed here, per device, and reach the webview as
//! [`PlatformDisclosureVm`] over `platform_facts`; the front renders them and
//! decides nothing. Each list is mirrored one-to-one into its doc's
//! *Limitations* list — [`IPHONE_LINES`] into `docs/ios.md`, [`android`]'s
//! tablet wording into `docs/android.md` — and
//! `keeper-core/tests/platform_disclosure_mirrors_docs.rs` reads both files from
//! disk and fails when a list and its doc differ. Edit both together or neither.
//!
//! Project voice: sentence case, no exclamation marks, honest
//! consequence-naming; each line names a fact a person can act on — what the
//! device does differently, and what stays on the Mac (AD-201, AD-203).

use crate::vm::PlatformDisclosureVm;

/// The iOS armed-listening limits sentence (AD-169, AD-193), shared with
/// `keeper_recordings::voice::platform::VoicePlatform::IOS.limits`.
pub const IOS_VOICE_LIMITS: &str = "Turn listening on while keeper is in front and it keeps listening when another app is in front or the screen is locked, for 15 minutes; then it stops until you open keeper again. Siri or an app that takes the microphone pauses it and keeper resumes on its own; a phone call ends it until you open keeper again. It stops when you turn it off or when keeper is force-quit. The orange microphone indicator stays on the whole time and cannot be hidden, and listening uses battery.";

/// What armed listening is on Android, beside the switch and in About — one
/// sentence for every Android device (AD-169), shared with
/// `keeper_recordings::voice::platform::ANDROID_LIMITS`.
pub const ANDROID_VOICE_LIMITS: &str = "Turn listening on while keeper is in front and it listens while keeper stays in front with the screen on. Switching to another app or turning the screen off stops it, and it starts again whenever keeper is back in front, after a relaunch too. Where this device has no echo canceller, keeper stops listening while it speaks, so saying the stop word over an answer does nothing and the button stops it. It stops when you turn it off. Android shows its microphone indicator the whole time, and listening uses battery.";

/// The Android version voice starts from, as a person names it.
pub const ANDROID_VOICE_FROM: &str = "Android 13";

/// The Android disclosure's line about voice on a device called `noun`.
pub fn android_voice_disclosure_line(noun: &str) -> String {
    format!(
        "Voice works from {ANDROID_VOICE_FROM}: speech is recognised on this {noun} and never sent to a server, and the answer is read aloud. There are no turn models here, so keeper waits for a pause after you stop. {ANDROID_VOICE_LIMITS}"
    )
}

/// Which reduced build is speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// keeper on iOS.
    Iphone,
    /// keeper on an Android device whose smallest width is at least 600 dp.
    AndroidTablet,
    /// keeper on any other Android device.
    AndroidPhone,
}

impl Device {
    /// What an Android device is called in keeper's sentences; `None` for an
    /// iPhone.
    #[must_use]
    pub fn android_noun(self) -> Option<&'static str> {
        match self {
            Self::Iphone => None,
            Self::AndroidTablet => Some("tablet"),
            Self::AndroidPhone => Some("phone"),
        }
    }
}

/// The iPhone's eight lines (rewritten by Epic 66, Story 66.6, after the phone
/// gained the folder; the first and seventh by Epic 67, Story 67.4, once a
/// spoken turn finished with the screen locked; the first by 98.1 for push; the
/// fifth by 98.2 for the sessions board; the second through fourth by 119.5
/// for `keeper-files` drives).
///
/// The first line's two exceptions are `NO_BACKGROUND_SYNC_SENTENCE`'s
/// (push, AD-412; the voice banner, AD-207), in the list's voice. The eighth
/// line IS [`IOS_VOICE_LIMITS`] (AD-193): the sentence read here
/// before switching listening on is the sentence shown beside the switch.
pub const IPHONE_LINES: [&str; 8] = [
    "keeper syncs and notifies about messages only while it's open. Two things still reach you while it is closed: with a build signed by your own paid Apple team and a push gateway you run, your agents' approval requests and your own agent's answers arrive as notifications through it, read on this phone (nothing else shows, and only ids pass through your gateway and Apple, never words); and a voice session you left listening answers with the screen locked and posts what it heard as a banner from this phone.",
    "Each drive lives in a folder inside keeper's own storage on this phone (not in iCloud backups): it holds the notes vault and sessions board plus what you open, and fetches other files when you open them, up to a 2 GB budget for files that are not pinned, past which keeper refuses the next download and deletes nothing.",
    "Drives sync only while keeper is in front (when you open it, return to it, save a note or pull to refresh), never in the background. A Keeperbook page you have open is merged with what others write on it, as on a computer; of any other file nothing is merged — when this phone and another device both change it, the other version is kept as a conflict copy beside it.",
    "Notes live in that drive folder too: list, search, read and edit them here, and saves sync while keeper is in front.",
    "The sessions board is here too: read a session's cards and move one with Move to…, and an agent's approvals are decided in Agents; creating and archiving sessions stays on your Mac, with tasks, the self-hosted bridge runner, screen recording and the global summon hotkey.",
    "Updates arrive by reinstalling keeper from your Mac — Check for updates in About says when a new version is out — and its signature renews every 7 days.",
    "Listening for the wake phrase starts in keeper, and then keeps working for 15 minutes with another app in front or the screen locked; the answer is spoken there too, and saying \"stop\" (or the stop word you chose) ends it. Speech is recognised on this phone and never sent to a server.",
    IOS_VOICE_LIMITS,
];

/// The Android lines for a device called `noun` ("tablet" or "phone"):
/// no agent runs on it, no screen recording or transcription, the board reads,
/// moves and decides as on the phone, push arrives through the person's
/// UnifiedPush distributor ([`android_push_line`]), and voice works while
/// keeper is in front (`voice::android::disclosure_line`).
pub fn android(noun: &str) -> Vec<String> {
    vec![
        format!("No agent runs on this {noun}: your agents run on the agents server you run, and keeper here talks to them."),
        format!("Each drive lives in a folder inside keeper's private files directory on this {noun} (no backups): it holds the notes vault and sessions board plus what you open, and fetches other files when you open them, up to a 2 GB budget for files that are not pinned, past which keeper refuses the next download and deletes nothing."),
        format!("Drives sync only while keeper is in front (when you open it, return to it, save a note or pull to refresh), never in the background. A Keeperbook page you have open is merged with what others write on it, as on a computer; of any other file nothing is merged — when this {noun} and another device both change it, the other version is kept as a conflict copy beside it."),
        "The sessions board is here: read a session's cards and move one with Move to…, and an agent's approvals are decided in Agents; creating and archiving sessions stays on your Mac.".to_owned(),
        format!("No screen recording and no transcription on this {noun}."),
        android_push_line(noun),
        android_voice_disclosure_line(noun),
        "Updates arrive by installing a new build, signed with your own key and sideloaded; Check for updates in About says when a new version is out.".to_owned(),
    ]
}

/// What reaches an Android device called `noun` while keeper is not in front
/// (98.4, AD-414): push through the person's UnifiedPush distributor, read by
/// keeper itself while Android keeps it running, and only a sign that
/// something arrived once Android has stopped it
/// (`agents::unifiedpush`). Also the note under Settings → Notifications'
/// push status there.
pub fn android_push_line(noun: &str) -> String {
    format!(
        "keeper syncs and notifies about messages only while it is open. With a UnifiedPush distributor whose server is also a Matrix push gateway, your agents' approval requests and your own agent's answers reach this {noun} while keeper runs in the background, read on this {noun} (nothing else shows, and only ids pass through that server, never words); once Android has stopped keeper, a push only says that something arrived."
    )
}

/// The disclosure `device` shows: its heading, its lines, and the doc that
/// says the same thing at length.
pub fn disclosure(device: Device) -> PlatformDisclosureVm {
    match device {
        Device::Iphone => PlatformDisclosureVm {
            heading: "On this iPhone".to_owned(),
            lines: IPHONE_LINES.iter().map(|line| (*line).to_owned()).collect(),
            docs_url: "https://github.com/tgorka/keeper/blob/main/docs/ios.md".to_owned(),
            docs_label: "What's different on iPhone".to_owned(),
        },
        Device::AndroidTablet | Device::AndroidPhone => {
            let noun = if device == Device::AndroidTablet {
                "tablet"
            } else {
                "phone"
            };
            PlatformDisclosureVm {
                heading: format!("On this {noun}"),
                lines: android(noun),
                docs_url: "https://github.com/tgorka/keeper/blob/main/docs/android.md".to_owned(),
                docs_label: "What's different on Android".to_owned(),
            }
        }
    }
}
