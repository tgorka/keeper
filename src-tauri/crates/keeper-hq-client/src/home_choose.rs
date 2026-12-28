//! Choosing channel and features from Home (story home-2.1): the one entry
//! point both modes call, the embedded app's `home_choose` command and
//! `keeperd`'s window call of the same name.
//!
//! Serializes under [`Hq::publishing`] so two quick clicks read the newest
//! document (including any waiting local text) and both stand. When
//! `settings/<own domain>-channels.toml` or `-features.toml` exists on the
//! person's drive (P1-REQ-08), checks it matches what is published and writes
//! the file FIRST so a cut between writing the file and writing the row cannot
//! lose the choice.

use keeper_accounts_api::DomainKind;
use keeper_core::org_account::layout::DeviceClass;
use keeper_files::queue::{PendingBody, PendingOp};
use keeper_files::{Files, FilesError, Layout, PutOutcome, Relies, Target as FilesTarget};
use keeper_files_api::rows::Kind;
use keeper_settings::home::{HomeChoice, HomeChoiceOutcomeVm, HomeSettingsFileVm};
use keeper_settings::home_choose::{choose, SettingsFileSync};
use keeper_settings::publish::Target;
use keeper_settings::SettingsError;
use keeper_settings_api::home::CHANNELS_KEY;
use keeper_settings_api::write::DomainKind as SettingsDomainKind;

use crate::attachments::content_address;
use crate::{lock, sessions, Hq};

fn refused(sentence: impl Into<String>) -> HomeChoiceOutcomeVm {
    HomeChoiceOutcomeVm {
        accepted: false,
        sentence: Some(sentence.into()),
        file: None,
    }
}

fn point_at(domain: &str, path: String, sentence: impl Into<String>) -> HomeChoiceOutcomeVm {
    HomeChoiceOutcomeVm {
        accepted: false,
        sentence: Some(sentence.into()),
        file: Some(HomeSettingsFileVm {
            domain: domain.to_owned(),
            path,
        }),
    }
}

/// Synchronises `settings/<domain>-channels.toml` or `-features.toml` on the
/// person's drive through `keeper-files` (P1-REQ-08).
struct DriveSettingsFileSync<'a> {
    hq: &'a Hq,
    open_files: &'a dyn Fn(&str) -> Option<Files>,
    #[cfg(test)]
    after_file_write: Option<&'a dyn Fn() -> Result<(), SettingsError>>,
}

impl DriveSettingsFileSync<'_> {
    fn open(&self, domain: &str) -> Option<Files> {
        if let Some(files) = (self.open_files)(domain) {
            return Some(files);
        }
        let (server, state_dir) = self.hq.files_state(domain)?;
        let (source, _) = self.hq.held_domain(domain)?;
        Files::new(&server, source, None, &Layout::under(&state_dir)).ok()
    }

    /// Reads the newest text of `entry_id` on this device: a pending put in the
    /// queue if one exists, else the file's cached/fetched body via `Files::get`.
    fn current_file_text(files: &Files, entry_id: &str) -> Result<String, String> {
        let pending = files.pending().map_err(|error| error.to_string())?;
        if let Some(queued) = pending
            .iter()
            .rev()
            .find(|p| matches!(&p.op, PendingOp::Replace { entry_id: id, .. } if id == entry_id))
        {
            return Self::read_pending_text(files, queued);
        }
        let fetched = files
            .get(&FilesTarget::Entry(entry_id.to_owned()), &mut |_| {})
            .map_err(|error| error.to_string())?;
        std::fs::read_to_string(&fetched.file).map_err(|error| error.to_string())
    }

    fn read_pending_text(
        files: &Files,
        queued: &keeper_files::queue::Pending,
    ) -> Result<String, String> {
        if let Some(PendingBody::Source(path)) = &queued.body {
            if let Ok(text) = std::fs::read_to_string(path) {
                return Ok(text);
            }
        }
        let cached = files
            .cache()
            .valid(&queued.content_id, queued.size)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "pending settings file body is not cached".to_owned())?;
        std::fs::read_to_string(cached).map_err(|error| error.to_string())
    }
}

impl SettingsFileSync for DriveSettingsFileSync<'_> {
    fn write_if_present(
        &self,
        domain: &str,
        key: &'static str,
        published_text: Option<&str>,
        next_text: &str,
    ) -> Result<Option<HomeChoiceOutcomeVm>, SettingsError> {
        let Some(files) = self.open(domain) else {
            return Ok(None);
        };
        let drives = match files.person_drives() {
            Ok(drives) => drives,
            Err(error) => {
                tracing::debug!(domain, %error, "home_choose: person drives not read");
                return Ok(None);
            }
        };
        if drives.is_empty() {
            return Ok(None);
        }
        let suffix = if key == CHANNELS_KEY {
            "channels"
        } else {
            "features"
        };
        let file_name = format!("{domain}-{suffix}.toml");
        let expected_path = format!("settings/{file_name}");

        let pending = files
            .pending()
            .map_err(|error| SettingsError::Table(error.to_string()))?;
        // Each file with the content of the text that was read of it, which this choice goes into.
        let mut to_update: Vec<(String, String)> = Vec::new();

        for drive in &drives {
            match files.resolve_path(&drive.name, &expected_path) {
                Ok(entry) if entry.kind == Kind::File => {
                    let (_, exact_path) = files
                        .path_of(&entry)
                        .map_err(|error| SettingsError::Table(error.to_string()))?;
                    // Settings documents are matched to the letter (`document_at`).
                    if exact_path != expected_path {
                        continue;
                    }
                    let Ok(file_text) = Self::current_file_text(&files, &entry.id) else {
                        return Ok(Some(point_at(
                            domain,
                            expected_path,
                            format!(
                                "Not changed. keeper could not read settings/{file_name} to check \
                                 whether it matches what is published. Open it when online."
                            ),
                        )));
                    };
                    if published_text != Some(file_text.as_str()) {
                        return Ok(Some(point_at(
                            domain,
                            expected_path,
                            format!(
                                "Not changed. settings/{file_name} has changes that are not \
                                 published yet. Open it and save to publish them first."
                            ),
                        )));
                    }
                    to_update.push((entry.id, content_address(file_text.as_bytes())));
                }
                Ok(_) | Err(FilesError::NotFound(_)) => {
                    // Also check for an offline-queued creation of the exact settings file.
                    if let Ok(settings_dir) = files.resolve_path(&drive.name, "settings") {
                        if let Ok((_, dir_path)) = files.path_of(&settings_dir) {
                            if dir_path == "settings" {
                                let created = pending.iter().rev().find(|p| {
                                    matches!(
                                        &p.op,
                                        PendingOp::Create { parent_id, name, .. }
                                            if parent_id == &settings_dir.id && name == &file_name
                                    )
                                });
                                if let Some(queued) = created {
                                    let file_text = Self::read_pending_text(&files, queued).ok();
                                    if file_text.as_deref() != published_text
                                        || published_text.is_none()
                                    {
                                        return Ok(Some(point_at(
                                            domain,
                                            expected_path,
                                            format!(
                                                "Not changed. settings/{file_name} has changes that \
                                                 are not published yet. Open it and save to publish \
                                                 them first."
                                            ),
                                        )));
                                    }
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(domain, path = %expected_path, %error, "home_choose: settings file lookup failed");
                    return Ok(Some(point_at(
                        domain,
                        expected_path,
                        format!(
                            "Not changed. keeper could not check settings/{file_name} on this device."
                        ),
                    )));
                }
            }
        }

        if to_update.is_empty() {
            return Ok(None);
        }

        let staged = files
            .stage_bytes(next_text.as_bytes())
            .map_err(|error| SettingsError::Table(error.to_string()))?;
        for (entry_id, made_from) in to_update {
            // Two choices before the drive answers are one change of the file: the second has the
            // first in it and takes its place. Over any other text it is refused.
            let report = match files.put_relying(
                &staged,
                &FilesTarget::Entry(entry_id),
                Relies::Bytes(&made_from),
                (true, false),
                &mut |_| {},
            ) {
                Ok(Some(report)) => report,
                not_put => {
                    let error = not_put.err();
                    tracing::warn!(domain, path = %expected_path, ?error, "home_choose: settings file write failed");
                    return Ok(Some(point_at(
                        domain,
                        expected_path,
                        format!(
                            "Not changed. keeper could not update settings/{file_name}. Open it \
                             and save your changes there."
                        ),
                    )));
                }
            };
            match report.outcome {
                PutOutcome::Accepted | PutOutcome::Queued | PutOutcome::Sent => {}
                PutOutcome::ConflictCopy { .. } => {
                    return Ok(Some(point_at(
                        domain,
                        expected_path,
                        format!(
                            "Not changed. settings/{file_name} was changed elsewhere first. Open \
                             it and review your changes."
                        ),
                    )));
                }
                PutOutcome::Refused { .. }
                | PutOutcome::Dropped(_)
                | PutOutcome::Recreated { .. } => {
                    return Ok(Some(point_at(
                        domain,
                        expected_path,
                        format!(
                            "Not changed. keeper could not update settings/{file_name}. Open it \
                             and save your changes there."
                        ),
                    )));
                }
            }
        }

        #[cfg(test)]
        if let Some(hook) = self.after_file_write {
            hook()?;
        }

        Ok(None)
    }
}

impl Hq {
    /// Applies a person's channel or feature choice from Home to their own
    /// personal domain document, synchronising `settings/<own domain>-*.toml`
    /// first if it exists on their drive (P1-REQ-08). Blocking.
    pub fn home_choose(
        &self,
        class: DeviceClass,
        choice: &HomeChoice,
        open_files: impl Fn(&str) -> Option<Files>,
    ) -> HomeChoiceOutcomeVm {
        self.home_choose_inner(
            class,
            choice,
            &open_files,
            #[cfg(test)]
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn home_choose_with_cut(
        &self,
        class: DeviceClass,
        choice: &HomeChoice,
        open_files: impl Fn(&str) -> Option<Files>,
        after_file_write: impl Fn() -> Result<(), SettingsError>,
    ) -> HomeChoiceOutcomeVm {
        self.home_choose_inner(class, choice, &open_files, Some(&after_file_write))
    }

    fn home_choose_inner(
        &self,
        class: DeviceClass,
        choice: &HomeChoice,
        open_files: &dyn Fn(&str) -> Option<Files>,
        #[cfg(test)] after_file_write: Option<&dyn Fn() -> Result<(), SettingsError>>,
    ) -> HomeChoiceOutcomeVm {
        let (personal_domain, delegated, domains, removed) = {
            let inner = lock(&self.inner);
            let listed = &inner.domains.domains;
            let personal: Vec<&str> = listed
                .iter()
                .filter(|d| d.kind == DomainKind::Personal)
                .map(|d| d.name.as_str())
                .collect();
            if personal.len() > 1 {
                return refused(
                    "This device opens more than one personal drive, so keeper cannot tell which \
                     is yours.",
                );
            }
            let Some(&name) = personal.first() else {
                return refused(
                    "You do not have a personal drive on this device yet, so you cannot change \
                     these settings here.",
                );
            };
            let delegated = inner
                .authorization
                .delegated
                .get(name)
                .cloned()
                .unwrap_or_default();
            let domains: Vec<String> = listed.iter().map(|d| d.name.clone()).collect();
            let removed = inner.authorization.removed;
            (name.to_owned(), delegated, domains, removed)
        };

        let Some((source, waiting)) = self.held_domain(&personal_domain) else {
            return refused(
                "Your drive's settings are not on this device yet. They come with its next sync.",
            );
        };
        if self.organisation_beside(&personal_domain).is_err() {
            return refused(
                "The organisation's settings are not on this device now, so this cannot be \
                 changed here yet.",
            );
        }
        let general = self.general_replica();
        let device = self.device_facts(class);
        let domain_refs: Vec<&str> = domains.iter().map(String::as_str).collect();
        let target = Target {
            source: &source,
            kind: SettingsDomainKind::Personal,
            delegated: &delegated,
            domains: &domain_refs,
            removed,
            waiting: &waiting,
        };
        let file_sync = DriveSettingsFileSync {
            hq: self,
            open_files,
            #[cfg(test)]
            after_file_write,
        };

        let outcome = {
            let _one = lock(&self.publishing);
            if !self.waiting_write_allowed(&source.database, &source.actor, &source.replica) {
                return refused("This drive is no longer on this device.");
            }
            choose(
                &target,
                general.as_deref(),
                &device,
                choice,
                sessions::now_ms(),
                &file_sync,
            )
            .unwrap_or_else(|error| {
                tracing::warn!(domain = %personal_domain, %error, "home choice could not be saved");
                refused("Not saved. keeper could not write it on this device. Try again.")
            })
        };

        if outcome.accepted {
            self.touch();
        }
        outcome
    }
}
