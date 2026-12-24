//! The texts a model proposed for the folders and files of the drives
//! (`okf.describe`), as the person reads and decides them: by OKF directory,
//! every text of one together (graph-modules E02 S3, D-85). keeper's own
//! window reads these; no operation of the catalogue answers them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where texts wait for this person.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedFoldersVm {
    pub folders: Vec<ProposedFolderVm>,
    /// How many wait for something the map on this device does not have.
    pub elsewhere: u32,
    /// The domains that did not say what waits.
    pub unread: Vec<String>,
}

/// One folder whose texts are decided together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedFolderVm {
    pub server: String,
    pub domain: String,
    /// Its node's id.
    pub id: String,
    pub link: String,
    pub title: String,
    pub count: u32,
    /// The run of the job that wrote the newest of them, and when it was made.
    pub newest: String,
    #[ts(type = "number")]
    pub newest_at_ms: u64,
}

/// Every open text of one folder, in the order they are approved: what a
/// folder holds before the folder itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedTextsVm {
    pub server: String,
    pub domain: String,
    pub id: String,
    pub title: String,
    pub texts: Vec<ProposedTextVm>,
}

/// One proposal: what it would write on one folder or file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedTextVm {
    pub proposal_id: String,
    pub revision: String,
    /// The digest keeper computed over the change as shown here; a decision
    /// sends exactly this.
    pub digest: String,
    pub link: String,
    pub title: String,
    /// It is a folder's.
    pub folder: bool,
    /// The titles of the folders between the group's own and this one.
    pub path: Vec<String>,
    pub words: Vec<ProposedWordsVm>,
    /// A model made it from what people said.
    pub conversation: bool,
    #[ts(type = "number")]
    pub made_at_ms: u64,
    /// What this folder holds itself and has a sentence waiting: its own text was
    /// made from those too, also from one that is read under another folder.
    pub made_from: Vec<ProposedMemberVm>,
    /// Why it cannot land any more.
    pub held: Option<String>,
}

/// A member's proposal, and the member's title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedMemberVm {
    pub proposal_id: String,
    pub title: String,
}

/// Which text of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ProposedLevel {
    Title,
    /// Level 0.
    Sentence,
    /// Level 1.
    Overview,
}

/// New words beside those they replace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProposedWordsVm {
    pub level: ProposedLevel,
    /// `None`: what stands there is taken away.
    pub new: Option<String>,
    /// `None`: nothing stands there.
    pub old: Option<String>,
    /// No model wrote what stands there.
    pub old_by_person: bool,
}

/// A text the person decides, as they read it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextPickVm {
    pub proposal_id: String,
    pub revision: String,
    pub digest: String,
}

/// What became of one text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextDecidedVm {
    pub proposal_id: String,
    pub fate: TextFate,
    /// The event it landed with, by which it is undone.
    pub event_id: Option<String>,
    /// Why it did not land, or is not known to have.
    pub sentence: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TextFate {
    Approved,
    Refused,
    /// It did not land, and nothing was decided by this.
    Open,
    /// Sent, and the server has not answered: it may still land.
    Sent,
    /// Approved, and taken back.
    Undone,
}
