//! Which files the models are. The list with their checksums lies beside them
//! and is itself held to a checksum the caller was given, so nobody who can
//! write to the folder can put another model there.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use keeper_recordings::transcription::ModelSet;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// The list's name in the models' folder.
pub const LIST: &str = "transcribe-models.toml";

/// Why a set of models is not opened.
#[derive(Debug, thiserror::Error)]
pub enum ModelsError {
    #[error("the list of models could not be read: {0}")]
    List(String),
    #[error("the list of models is not the one expected")]
    AnotherList,
    #[error("{0} is not in the models' folder or could not be read")]
    Missing(String),
    #[error("{0} is not the model it should be")]
    Changed(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    /// Folder of the speech model: `encoder`, `decoder`, `joiner` `.int8.onnx` and `tokens.txt`.
    speech: String,
    /// The folder that tells voices apart: `model.onnx`.
    speakers: String,
    /// The voice model's folder, `model.onnx`; its name is the bank's id for its vectors.
    voice: String,
    /// Optional speech-activity model folder: `model.onnx`.
    #[serde(default)]
    vad: Option<String>,
    /// Path below the models' folder, and its sha256.
    files: BTreeMap<String, String>,
}

/// A checked set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub speech: PathBuf,
    pub speakers: PathBuf,
    pub voice: PathBuf,
    pub vad: Option<PathBuf>,
    /// What a transcript says of the engine that wrote it.
    pub set: ModelSet,
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&buffer[..read]);
    }
}

/// Reads the list below `root`, holds it to `expected` and every file to the list.
///
/// # Errors
/// [`ModelsError`], naming the first file that is not what it should be.
pub fn check(root: &Path, expected: &str) -> Result<Checked, ModelsError> {
    let raw = std::fs::read(root.join(LIST)).map_err(|e| ModelsError::List(e.to_string()))?;
    if !hex::encode(Sha256::digest(&raw)).eq_ignore_ascii_case(expected) {
        return Err(ModelsError::AnotherList);
    }
    let text = String::from_utf8(raw).map_err(|e| ModelsError::List(e.to_string()))?;
    let list: List = toml::from_str(&text).map_err(|e| ModelsError::List(e.to_string()))?;
    let needed = [
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ]
    .map(|file| format!("{}/{file}", list.speech))
    .into_iter()
    .chain([&list.speakers, &list.voice].map(|dir| format!("{dir}/model.onnx")))
    .chain(list.vad.as_deref().map(|dir| format!("{dir}/model.onnx")));
    for file in needed {
        if !list.files.contains_key(&file) {
            return Err(ModelsError::List(format!("it does not name {file}")));
        }
    }
    for (file, sum) in &list.files {
        let below = Path::new(file);
        if !below
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(ModelsError::List(format!("{file} is no path below it")));
        }
        let found = sha256(&root.join(below)).map_err(|_| ModelsError::Missing(file.clone()))?;
        if !found.eq_ignore_ascii_case(sum) {
            return Err(ModelsError::Changed(file.clone()));
        }
    }
    Ok(Checked {
        speech: root.join(&list.speech),
        speakers: root.join(&list.speakers).join("model.onnx"),
        voice: root.join(&list.voice).join("model.onnx"),
        vad: list
            .vad
            .as_deref()
            .map(|dir| root.join(dir).join("model.onnx")),
        set: ModelSet {
            asr_dir: list.speech,
            diarizer_dir: list.speakers,
            embedding_model: list.voice,
            ..ModelSet::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(root: &Path) -> String {
        let mut list = "speech = \"s\"\nspeakers = \"d\"\nvoice = \"v\"\n[files]\n".to_owned();
        for file in [
            "s/encoder.int8.onnx",
            "s/decoder.int8.onnx",
            "s/joiner.int8.onnx",
            "s/tokens.txt",
            "d/model.onnx",
            "v/model.onnx",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            std::fs::write(&path, file).expect("file");
            list += &format!("\"{file}\" = \"{}\"\n", hex::encode(Sha256::digest(file)));
        }
        std::fs::write(root.join(LIST), &list).expect("list");
        hex::encode(Sha256::digest(&list))
    }

    #[test]
    fn a_whole_set_is_opened_and_names_itself_in_the_transcript() {
        let dir = tempfile::tempdir().expect("dir");
        let sum = set(dir.path());
        let checked = check(dir.path(), &sum).expect("checked");
        assert_eq!(checked.set.embedding_model, "v");
        assert_eq!(checked.voice, dir.path().join("v/model.onnx"));
        assert_eq!(checked.vad, None);
    }

    #[test]
    fn an_optional_vad_model_is_checked_like_the_others() {
        let dir = tempfile::tempdir().expect("dir");
        let _ = set(dir.path());
        let vad_file = dir.path().join("a/model.onnx");
        std::fs::create_dir_all(vad_file.parent().expect("parent")).expect("dir");
        std::fs::write(&vad_file, "a/model.onnx").expect("write");
        let base = std::fs::read_to_string(dir.path().join(LIST)).expect("list");
        let with_vad = format!(
            "vad = \"a\"\n{base}\"a/model.onnx\" = \"{}\"\n",
            hex::encode(Sha256::digest("a/model.onnx"))
        );
        std::fs::write(dir.path().join(LIST), &with_vad).expect("write");
        let sum = hex::encode(Sha256::digest(&with_vad));
        let checked = check(dir.path(), &sum).expect("checked");
        assert_eq!(checked.vad, Some(vad_file.clone()));

        std::fs::write(&vad_file, "tampered").expect("write");
        assert!(
            matches!(check(dir.path(), &sum), Err(ModelsError::Changed(f)) if f == "a/model.onnx")
        );

        let missing_entry = format!("vad = \"a\"\n{base}");
        std::fs::write(dir.path().join(LIST), &missing_entry).expect("write");
        assert!(matches!(
            check(dir.path(), &hex::encode(Sha256::digest(&missing_entry))),
            Err(ModelsError::List(_))
        ));
    }

    #[test]
    fn a_changed_model_a_missing_one_and_another_list_are_each_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let sum = set(dir.path());
        std::fs::write(dir.path().join("v/model.onnx"), "other").expect("write");
        assert!(
            matches!(check(dir.path(), &sum), Err(ModelsError::Changed(f)) if f == "v/model.onnx")
        );
        std::fs::remove_file(dir.path().join("v/model.onnx")).expect("remove");
        assert!(matches!(
            check(dir.path(), &sum),
            Err(ModelsError::Missing(_))
        ));
        assert!(matches!(
            check(dir.path(), &"0".repeat(64)),
            Err(ModelsError::AnotherList)
        ));
    }

    #[test]
    fn a_list_that_leaves_a_file_out_or_points_outside_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        set(dir.path());
        for (from, to) in [
            ("\"s/tokens.txt\"", "\"s/other.txt\""),
            ("[files]", "[files]\n\"../x\" = \"0\""),
        ] {
            let list = std::fs::read_to_string(dir.path().join(LIST)).expect("list");
            let other = list.replace(from, to);
            let kept = dir.path().join("kept");
            std::fs::create_dir_all(&kept).expect("dir");
            std::fs::write(kept.join(LIST), &other).expect("write");
            let refused = check(&kept, &hex::encode(Sha256::digest(&other)));
            assert!(matches!(refused, Err(ModelsError::List(_))), "{refused:?}");
        }
    }
}
