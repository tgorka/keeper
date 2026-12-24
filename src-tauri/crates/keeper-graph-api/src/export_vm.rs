//! `graph.export`: one collection leaves as an OKF 0.3 bundle (graph-modules
//! E06 S6, D-96). Data only: what stands in a bundle is `keeper-graph`'s to say.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Target;

/// The folder keeper keeps in the folder of every drive on this computer
/// (`keeper-folder`'s `MARKER_DIR`): what lies beside it, or below, lies in a
/// drive.
pub const DRIVE_MARK: &str = ".keeper-sync";

/// `graph.export`: write a collection with everything below it into a folder of
/// this computer. Only the person at keeper's own window asks for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub target: Target,
    /// The folder, topic or module that leaves.
    pub collection: String,
    /// Where it goes: the whole path of a folder that is there, is empty and
    /// lies in no drive.
    pub folder: String,
    /// What is private goes along: a page or a file tagged so, and all that lies in
    /// a folder that is. Without it these are left out and counted.
    #[serde(default)]
    pub private: bool,
    /// Only say how many private ones there are, and write nothing.
    #[serde(default)]
    pub look: bool,
    /// The `run` of an answer that was still at work: how far it is now. Left
    /// out, an export is started.
    #[serde(default)]
    pub run: Option<String>,
}

/// How an export stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphExportVm {
    /// The whole bundle stands in the folder.
    pub ok: bool,
    /// It is still written: ask again with this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub run: Option<String>,
    /// What came of it, or why nothing was written, or what stands there of one
    /// that stopped half way.
    pub sentence: String,
    /// The folder, as it is really called.
    pub folder: String,
    /// The pages that stand there now, listings not counted.
    pub pages: u32,
    /// The other files that do.
    pub assets: u32,
    /// How many of both there will be, once that is known.
    pub of: u32,
    /// How many of both are private.
    pub private: u32,
    /// How many private ones were left out; how many there are, where it only
    /// looked.
    pub private_left: u32,
    /// It looked as it was asked to, and wrote nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub looked: bool,
    /// How many relations lead to something outside the collection. The bundle
    /// does not name what they lead to.
    pub ties_left: u32,
    /// Everything that is not in the bundle, or not as it was.
    pub left_out: Vec<GraphExportLeftVm>,
}

/// One thing an export left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphExportLeftVm {
    /// Its title, or its file's name, with the folder of the bundle it would
    /// have been in.
    pub name: String,
    pub why: String,
}
