//! Restore-started Matrix single sign-on attempts (story 102.9, R500).
//!
//! Joins [`keeper_core::org_account::state::RestoreFacts`] to
//! [`crate::oauth::OAuthFlowRegistry`] without pulling the OAuth registry back
//! into `keeper-core`.

use std::future::Future;

use keeper_core::error::{AuthError, CoreError};
use keeper_core::org_account::state::{RestoreFacts, RestoreFactsAccess, RestoreSignInEnd};
use keeper_core::sign_in_link::SignInLinkVm;

use crate::oauth::{CancelLatch, OAuthFlowRegistry};

/// One restore-started Matrix sign-in, from before it is spawned until it
/// ends (story 102.9, R500). It owns its row in [`RestoreFacts`] while that
/// row is still its own: a later restore's attempt, or the account's
/// replacement, takes the row, and from then on this attempt's late link and
/// ending change nothing. It also owns Cancel from its creation — the latch
/// is taken before the row offers Cancel, so a Cancel during server
/// discovery, before the flow is registered, still ends it.
#[derive(Debug)]
pub struct RestoreSignInAttempt {
    owner: u64,
    cancel: CancelLatch,
}

/// Where one attempt's authorization page goes: its own row, never another
/// attempt's.
#[derive(Clone)]
pub struct RestoreSignInLinks {
    owner: u64,
    facts: RestoreFactsAccess,
}

/// Start the restore's Matrix sign-in to `homeserver` on `flows` — the Matrix
/// sign-in registry `cancel_oidc` drains. Call it before spawning the sign-in:
/// the new attempt owns the row from here on, and Cancel reaches it from here
/// on, before its flow is even registered (R500). An earlier attempt still
/// running loses the row.
pub fn begin_matrix_sign_in(
    restore: &mut RestoreFacts,
    homeserver: &str,
    flows: &OAuthFlowRegistry,
) -> RestoreSignInAttempt {
    let owner = restore.start_matrix_sign_in(homeserver);
    let cancel = flows.cancel_latch();
    RestoreSignInAttempt { owner, cancel }
}

impl RestoreSignInAttempt {
    /// The latch to hand the sign-in (`auth::login_oidc`), taken when the
    /// attempt began.
    pub fn cancel(&self) -> CancelLatch {
        self.cancel.clone()
    }

    /// Run `sign_in` — given where its links go — and record how it ended,
    /// both only while this attempt still owns its row. The ending's
    /// sentence is on the account's surface; a failure's WARN is here (R381).
    pub async fn run<F, Fut>(self, facts: RestoreFactsAccess, sign_in: F)
    where
        F: FnOnce(RestoreSignInLinks) -> Fut,
        Fut: Future<Output = Result<(), CoreError>>,
    {
        let links = RestoreSignInLinks {
            owner: self.owner,
            facts: facts.clone(),
        };
        let end = match sign_in(links).await {
            Ok(()) => RestoreSignInEnd::SignedIn,
            Err(CoreError::Auth(AuthError::OAuthCancelled)) => {
                tracing::info!("account: the restored Matrix sign-in was cancelled");
                RestoreSignInEnd::Cancelled
            }
            Err(error) => {
                tracing::warn!(reason = %error, "account: the restored Matrix sign-in did not finish");
                match error {
                    CoreError::Auth(AuthError::OAuthTimedOut) => RestoreSignInEnd::TimedOut,
                    CoreError::Auth(AuthError::NoAnswer(sentence)) => {
                        RestoreSignInEnd::NoAnswer(sentence)
                    }
                    error => RestoreSignInEnd::Failed(error.to_string()),
                }
            }
        };
        let owner = self.owner;
        (*facts)(&mut |restore| {
            if let Some(sign_in) = restore.matrix_sign_in_of(owner) {
                sign_in.ended = Some(end.clone());
            }
        });
    }
}

impl RestoreSignInLinks {
    /// One `Platform::show_sign_in_link` call of this attempt's sign-in.
    pub fn show(&self, flow: u64, link: Option<&SignInLinkVm>) {
        (*self.facts)(&mut |restore| {
            if let Some(sign_in) = restore.matrix_sign_in_of(self.owner) {
                sign_in.link.apply(flow, link);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use keeper_core::org_account::descriptor;
    use keeper_core::org_account::state::{
        vm, AccountFacts, AccountIdentityVm, AccountPhase, AccountStateVm,
    };
    use keeper_core::sign_in_link::{SignInLinkVm, NOT_OPENED};

    fn signed_in() -> AccountFacts {
        let d = descriptor::parse_json(
            r#"{
                "version": 1, "id": "acme", "name": "Acme",
                "auth": { "issuer": "https://id.acme.dev", "client_id": "keeper" },
                "config": { "url": "https://git.acme.dev/people/keeper-config.git" }
            }"#,
        )
        .expect("descriptor");
        AccountFacts {
            descriptor: Some(d),
            identity: Some(AccountIdentityVm {
                login: "tgorka".to_owned(),
                display_name: "Tomasz".to_owned(),
                email: None,
                roles: Vec::new(),
            }),
            phase: AccountPhase::Idle,
            last_synced_ms: Some(1_000),
            ..Default::default()
        }
    }

    /// The single sign-on a restore starts by itself has its own place on
    /// the account's surface: its link while it waits, beside Cancel, apart
    /// from the account's own sign-in; once it ended, its outcome and no
    /// link (102.9, R480/02, R481).
    #[test]
    fn the_restores_matrix_sign_in_carries_its_own_link_and_outcome() {
        let link = SignInLinkVm {
            url: "https://mas.acme.dev/authorize?state=r1".to_owned(),
            not_opened: Some(NOT_OPENED.to_owned()),
        };
        let mut facts = signed_in();
        let flows = OAuthFlowRegistry::new();
        let _attempt = begin_matrix_sign_in(&mut facts.restore, "https://matrix.acme.dev", &flows);
        let restore = facts.restore.matrix_sign_in.as_mut().expect("started");
        restore.link.apply(7, Some(&link));
        let waiting = vm(&facts);
        assert_ne!(
            waiting.state,
            AccountStateVm::SigningIn,
            "the account's own state"
        );
        assert_eq!(waiting.sign_in_link, None, "not the account's sign-in");
        let shown = waiting.restore.matrix_sign_in.expect("its own place");
        assert!(shown.waiting && !shown.problem);
        assert_eq!(shown.link, Some(link.clone()));
        assert!(
            shown.sentence.contains("matrix.acme.dev"),
            "{}",
            shown.sentence
        );

        let restore = facts.restore.matrix_sign_in.as_mut().expect("started");
        restore.link.apply(7, None);
        restore.ended = Some(RestoreSignInEnd::TimedOut);
        // A delivery after the end draws nothing.
        restore.link.apply(7, Some(&link));
        let ended = vm(&facts).restore.matrix_sign_in.expect("its outcome");
        assert!(!ended.waiting && ended.problem);
        assert_eq!(ended.link, None);
        assert!(ended
            .sentence
            .ends_with("Sign in to it again from Add an account."));
    }

    /// A restore's single sign-on whose homeserver did not answer ends with
    /// the sentence naming it, as a problem, with no link — the sign-in never
    /// reached a page to finish by hand.
    #[tokio::test]
    async fn a_restore_sign_in_whose_server_did_not_answer_names_it() {
        let flows = OAuthFlowRegistry::new();
        let shared = Arc::new(Mutex::new(RestoreFacts::default()));
        let access: RestoreFactsAccess = {
            let shared = Arc::clone(&shared);
            Arc::new(move |change: &mut dyn FnMut(&mut RestoreFacts)| {
                change(&mut shared.lock().expect("facts"));
            })
        };
        let attempt = begin_matrix_sign_in(
            &mut shared.lock().expect("facts"),
            "https://matrix.acme.dev:8448",
            &flows,
        );
        let sentence = crate::oauth::no_answer("matrix.acme.dev:8448");
        let answer = sentence.clone();
        attempt
            .run(access, |_| async move {
                Err(CoreError::Auth(AuthError::NoAnswer(answer)))
            })
            .await;

        let mut facts = signed_in();
        facts.restore = shared.lock().expect("facts").clone();
        let row = vm(&facts).restore.matrix_sign_in.expect("its outcome");
        assert!(!row.waiting && row.problem);
        assert_eq!(row.link, None);
        assert_eq!(
            row.sentence,
            format!("{sentence} Sign in to it again from Add an account.")
        );
    }

    /// R500 (R102D2-01): a restore sign-in that is still running when the
    /// account is replaced and a new restore starts its own never writes the
    /// new one's row — neither its late link nor its ending — while the new
    /// attempt's own link and ending still land.
    #[tokio::test]
    async fn an_earlier_restore_sign_in_never_writes_the_row_a_later_one_owns() {
        let flows = OAuthFlowRegistry::new();
        let shared = Arc::new(Mutex::new(RestoreFacts::default()));
        let access: RestoreFactsAccess = {
            let shared = Arc::clone(&shared);
            Arc::new(move |change: &mut dyn FnMut(&mut RestoreFacts)| {
                change(&mut shared.lock().expect("facts"));
            })
        };
        let link = |state: &str| SignInLinkVm {
            url: format!("https://mas.acme.dev/authorize?state={state}"),
            not_opened: None,
        };

        let a = begin_matrix_sign_in(
            &mut shared.lock().expect("facts"),
            "https://matrix.acme.dev",
            &flows,
        );
        let (release_a, held_a) = tokio::sync::oneshot::channel::<()>();
        let late_link = link("a");
        let run_a = a.run(Arc::clone(&access), |links| async move {
            // A waits; meanwhile the account is replaced and B starts.
            let _ = held_a.await;
            links.show(1, Some(&late_link));
            Err(CoreError::Auth(AuthError::OAuthTimedOut))
        });
        let replace_then_start_b = async {
            // The account's replacement installs fresh facts …
            *shared.lock().expect("facts") = RestoreFacts::default();
            // … and a new restore starts B before A answers.
            let b = begin_matrix_sign_in(
                &mut shared.lock().expect("facts"),
                "https://matrix.acme.dev",
                &flows,
            );
            let before = shared.lock().expect("facts").clone();
            release_a.send(()).expect("A is still held");
            (b, before)
        };
        let ((), (b, before)) = tokio::join!(run_a, replace_then_start_b);

        let after = shared.lock().expect("facts").clone();
        assert_eq!(after, before, "A's link and ending leave B's row alone");
        let mut facts = signed_in();
        facts.restore = after;
        let row = vm(&facts).restore.matrix_sign_in.expect("B's row");
        assert!(row.waiting, "B still waits, with its Cancel");
        assert_eq!(row.link, None, "A's link is not drawn on B's row");

        let own_link = link("b");
        let seen = Arc::clone(&shared);
        b.run(Arc::clone(&access), |links| async move {
            links.show(2, Some(&own_link));
            let drawn = seen
                .lock()
                .expect("facts")
                .matrix_sign_in
                .as_ref()
                .and_then(|s| s.link.link().cloned());
            assert_eq!(drawn, Some(own_link), "B's own link lands");
            Err(CoreError::Auth(AuthError::OAuthCancelled))
        })
        .await;
        let mut facts = signed_in();
        facts.restore = shared.lock().expect("facts").clone();
        let row = vm(&facts).restore.matrix_sign_in.expect("B's row");
        assert!(!row.waiting, "B's own ending lands");
        assert!(row.sentence.contains("was cancelled"), "{}", row.sentence);
    }
}
