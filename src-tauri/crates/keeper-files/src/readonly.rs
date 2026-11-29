//! Read-only root presentation and freshness rules for shadowed drives.
//!
//! A domain whose `files_writes` is `shadow` is shown as a read-only root
//! beside its git-synced folder until cutover. Write verdicts and freshness
//! sentences are decided here in Rust so the webview renders without deciding.

use keeper_files_api::view::{DriveVm, Freshness, RunResult};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Files, FilesError};

/// A domain's `files_writes` setting as `keeper-files` needs it.
///
/// The caller maps discovery's field into this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writes {
    /// The drive is a read-only shadow copy of a git repository.
    Shadow,
    /// The drive accepts writes directly.
    Open,
}

/// Whether an entry may be changed here, and why not.
///
/// The pane renders this verdict directly without deciding policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteVerdict {
    /// Whether entries in this drive may be changed here.
    pub writable: bool,
    /// Plain-English explanation shown when writes are refused.
    pub reason: Option<String>,
}

/// Explanation shown when a drive is read-only because git remains the source of truth.
pub const SHADOW_REASON: &str = "This drive is a read-only copy of its git repository. Change it in the git-synced folder; the copy follows on its next update.";

/// Decides whether a drive with the given `files_writes` value accepts writes.
///
/// `Shadow` or an unknown value (`None`, closed by default) is not writable and
/// carries [`SHADOW_REASON`]; `Some(Writes::Open)` is writable with no reason.
#[must_use]
pub fn write_verdict(writes: Option<Writes>) -> WriteVerdict {
    match writes {
        Some(Writes::Open) => WriteVerdict {
            writable: true,
            reason: None,
        },
        Some(Writes::Shadow) | None => WriteVerdict {
            writable: false,
            reason: Some(SHADOW_REASON.to_owned()),
        },
    }
}

/// One cadence period in milliseconds; a copy is stale after two (NFR-E118-3).
pub const PERIOD_MS: i64 = 24 * 3600 * 1000;

/// Derived freshness state for a shadowed drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessState {
    /// No import run has been recorded yet.
    Never,
    /// An import run is currently in progress within the freshness window.
    Updating,
    /// The latest import succeeded within the freshness window.
    Current,
    /// More than two cadence periods have passed without a fresh import.
    Stale,
    /// The latest import run failed.
    Failed,
}

/// Sentence shown when no git import has run yet.
pub const NEVER_SENTENCE: &str = "This copy has not been updated from git yet.";

/// Sentence shown when the copy has not been updated for more than two periods.
pub const STALE_SENTENCE: &str =
    "This copy may be out of date: it has not been updated from git for more than two days.";

/// Sentence shown when the most recent git import failed.
pub const FAILED_SENTENCE: &str =
    "The last update from git failed; this copy shows the drive as of its last good update.";

/// What a read-only root shows about its freshness.
///
/// Carries the git commit time of the copy (`as_of_ms`), the derived state, and
/// a sentence for [`FreshnessState::Never`], [`FreshnessState::Stale`], and
/// [`FreshnessState::Failed`] (`None` for [`FreshnessState::Current`] and
/// [`FreshnessState::Updating`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshnessVm {
    /// Timestamp of the imported git commit (`last_commit_time_ms`).
    pub as_of_ms: Option<i64>,
    /// Derived freshness state.
    pub state: FreshnessState,
    /// Explanatory sentence when the state is `Never`, `Stale`, or `Failed`.
    pub sentence: Option<String>,
}

/// Derives the freshness view model for a domain at `now_ms`.
///
/// If there is no `last_run`, the state is [`FreshnessState::Never`]. If the
/// last run failed, the state is [`FreshnessState::Failed`]. Otherwise the
/// reference time is `ended_at_ms` (falling back to `started_at_ms`) when `Ok`,
/// or `started_at_ms` when `Running`; if `now_ms - reference > 2 * PERIOD_MS`,
/// the state is [`FreshnessState::Stale`], otherwise `Running` maps to
/// [`FreshnessState::Updating`] and `Ok` maps to [`FreshnessState::Current`].
#[must_use]
pub fn freshness_vm(freshness: &Freshness, now_ms: i64) -> FreshnessVm {
    let state = match &freshness.last_run {
        None => FreshnessState::Never,
        Some(run) => match run.result {
            RunResult::Failed => FreshnessState::Failed,
            RunResult::Ok => {
                let reference = run.ended_at_ms.unwrap_or(run.started_at_ms);
                if now_ms.saturating_sub(reference) > 2 * PERIOD_MS {
                    FreshnessState::Stale
                } else {
                    FreshnessState::Current
                }
            }
            RunResult::Running => {
                if now_ms.saturating_sub(run.started_at_ms) > 2 * PERIOD_MS {
                    FreshnessState::Stale
                } else {
                    FreshnessState::Updating
                }
            }
        },
    };

    let sentence = match state {
        FreshnessState::Never => Some(NEVER_SENTENCE.to_owned()),
        FreshnessState::Stale => Some(STALE_SENTENCE.to_owned()),
        FreshnessState::Failed => Some(FAILED_SENTENCE.to_owned()),
        FreshnessState::Current | FreshnessState::Updating => None,
    };

    FreshnessVm {
        as_of_ms: freshness.last_commit_time_ms,
        state,
        sentence,
    }
}

/// The read-only root of one shadowed drive: the drive, the verdict every entry
/// carries, and freshness.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyRoot {
    /// The drive metadata.
    pub drive: DriveVm,
    /// The write verdict carried by every entry under this root.
    pub write: WriteVerdict,
    /// The freshness view model for the domain.
    pub freshness: FreshnessVm,
}

impl Files {
    /// Reads `files.freshness` for this domain (`{version: 1, domain}`) and
    /// parses it into [`Freshness`].
    ///
    /// # Errors
    ///
    /// Returns any transport or read error from `files.freshness`, or
    /// `FilesError::Row("files.freshness: <err>")` if the payload cannot be
    /// deserialized into [`Freshness`].
    pub fn freshness(&self) -> Result<Freshness, FilesError> {
        let raw = self.read(
            "files.freshness",
            json!({ "version": 1, "domain": self.at().domain.as_str() }),
        )?;
        serde_json::from_value(raw)
            .map_err(|err| FilesError::Row(format!("files.freshness: {err}")))
    }

    /// Returns one [`ReadOnlyRoot`] per drive of this domain when `writes` is
    /// not `Some(Writes::Open)`, or an empty list for an open domain.
    ///
    /// Calls [`Files::freshness`] once and attaches the resulting freshness and
    /// write verdict to each drive.
    ///
    /// # Errors
    ///
    /// Returns any error from [`Files::freshness`] or [`Files::drives`].
    pub fn read_only_roots(
        &self,
        writes: Option<Writes>,
        now_ms: i64,
    ) -> Result<Vec<ReadOnlyRoot>, FilesError> {
        if writes == Some(Writes::Open) {
            return Ok(Vec::new());
        }
        let verdict = write_verdict(writes);
        let freshness = freshness_vm(&self.freshness()?, now_ms);
        let drives = self.drives()?;
        Ok(drives
            .into_iter()
            .map(|drive| ReadOnlyRoot {
                drive,
                write: verdict.clone(),
                freshness: freshness.clone(),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use keeper_files_api::view::{Freshness, ImportRun, RunResult};

    use super::{
        freshness_vm, write_verdict, FreshnessState, FreshnessVm, WriteVerdict, Writes,
        FAILED_SENTENCE, NEVER_SENTENCE, PERIOD_MS, SHADOW_REASON, STALE_SENTENCE,
    };

    const NOW_MS: i64 = 1_700_000_000_000;
    const HOUR_MS: i64 = 3_600_000;

    #[test]
    fn write_verdict_shadow_none_and_open() {
        assert_eq!(
            write_verdict(Some(Writes::Shadow)),
            WriteVerdict {
                writable: false,
                reason: Some(SHADOW_REASON.to_owned()),
            }
        );
        assert_eq!(
            write_verdict(None),
            WriteVerdict {
                writable: false,
                reason: Some(SHADOW_REASON.to_owned()),
            }
        );
        assert_eq!(
            write_verdict(Some(Writes::Open)),
            WriteVerdict {
                writable: true,
                reason: None,
            }
        );
    }

    #[test]
    fn freshness_never() {
        let freshness = Freshness {
            last_commit_time_ms: None,
            last_run: None,
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: None,
                state: FreshnessState::Never,
                sentence: Some(NEVER_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_current_ok_one_hour_ago() {
        let commit_ms = NOW_MS - 2 * HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - HOUR_MS - 5_000,
                ended_at_ms: Some(NOW_MS - HOUR_MS),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Current,
                sentence: None,
            }
        );
    }

    #[test]
    fn freshness_updating_running_started_one_hour_ago() {
        let commit_ms = NOW_MS - 3 * HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - HOUR_MS,
                ended_at_ms: None,
                result: RunResult::Running,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Updating,
                sentence: None,
            }
        );
    }

    #[test]
    fn freshness_stale_boundary() {
        let at_boundary = Freshness {
            last_commit_time_ms: Some(NOW_MS - 2 * PERIOD_MS),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 1_000,
                ended_at_ms: Some(NOW_MS - 2 * PERIOD_MS),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&at_boundary, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(NOW_MS - 2 * PERIOD_MS),
                state: FreshnessState::Current,
                sentence: None,
            }
        );

        let past_boundary = Freshness {
            last_commit_time_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 2_000,
                ended_at_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&past_boundary, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
                state: FreshnessState::Stale,
                sentence: Some(STALE_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_stale_while_running_over_two_periods() {
        let commit_ms = NOW_MS - 3 * PERIOD_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 1,
                ended_at_ms: None,
                result: RunResult::Running,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Stale,
                sentence: Some(STALE_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_failed_even_when_recent() {
        let commit_ms = NOW_MS - HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2_000,
                ended_at_ms: Some(NOW_MS - 1_000),
                result: RunResult::Failed,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Failed,
                sentence: Some(FAILED_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_as_of_ms_equals_last_commit_time_ms() {
        let commit_ms = NOW_MS - 5 * HOUR_MS;
        let with_commit = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 10_000,
                ended_at_ms: Some(NOW_MS - 5_000),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(freshness_vm(&with_commit, NOW_MS).as_of_ms, Some(commit_ms));

        let without_commit = Freshness {
            last_commit_time_ms: None,
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 10_000,
                ended_at_ms: Some(NOW_MS - 5_000),
                result: RunResult::Failed,
            }),
        };
        assert_eq!(freshness_vm(&without_commit, NOW_MS).as_of_ms, None);
    }
}
