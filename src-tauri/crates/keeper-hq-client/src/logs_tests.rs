//! What is shown of a log, and that no domain but the person's own has any (graph-modules E05 S5). Over real
//! rows and through keeperd it is tested in `keeper-daemon/src/tests_logs.rs`. Every line is made up.

use keeper_accounts::{DomainMemberVm, DomainVm, DomainsVm};
use keeper_accounts_api::DomainKind;

use super::*;
use keeper_core::org_account::log_upload::MAX_BYTES;

const HOME: &str = "/home/ada";
const SENT: &str = "# keeper.log of desk, keeper 9.9.9 (abc).\n\
     # The newest 512 KiB; the home folder is written as ~ and credentials as ***. keeper replaces this file.\n";

fn bundled(log: &str) -> Newest {
    let header = Header {
        device: "desk",
        version: "9.9.9",
        commit: "abc",
    };
    newest(&bundle("", log, Some(HOME), header))
}

/// E05-REQ-16: this device's own lines and another's are masked alike, the other's by this device too.
#[test]
fn a_token_and_the_home_folder_are_masked_on_either_log() {
    let log = "one WARN sent Authorization: Bearer planted-0123\n\
               two WARN opened /home/ada/notes/plan.md\n\
               three WARN https://ada:planted@git.example/x?access_token=planted\n";
    let masked = [
        "one WARN sent Authorization: Bearer ***",
        "two WARN opened ~/notes/plan.md",
        "three WARN https://***@git.example/x?access_token=***",
    ];
    assert_eq!(bundled(log).lines, masked);
    let sent = newest_sent(&format!("{SENT}{log}"), Some(HOME));
    assert_eq!(
        sent.lines, masked,
        "and what keeper put before it is no line"
    );
    // What was masked before it was sent stays as it is.
    let again = newest_sent(&format!("{SENT}{}\n", masked.join("\n")), None);
    assert_eq!(again.lines, masked);
    assert!(!again.more);
}

#[test]
fn the_newest_500_lines_are_shown_and_that_there_are_more_is_said() {
    let log: String = (0..MOST_LINES + 20)
        .map(|n| format!("line {n}\n"))
        .collect();
    for shown in [bundled(&log), newest_sent(&log, None)] {
        assert_eq!(shown.lines.len(), MOST_LINES);
        assert_eq!(shown.lines[0], "line 20");
        assert_eq!(shown.lines[MOST_LINES - 1], "line 519");
        assert!(shown.more);
    }
    let all: String = (0..MOST_LINES).map(|n| format!("line {n}\n")).collect();
    assert!(!bundled(&all).more);
}

#[test]
fn a_log_without_a_line_is_empty_and_a_vast_one_is_cut() {
    assert_eq!(bundled(""), Newest::default());
    assert_eq!(newest_sent(SENT, None), Newest::default());
    let vast = "x".repeat(1_023);
    let log: String = std::iter::repeat_n(format!("{vast}\n"), 2 * MAX_BYTES / 1_024).collect();
    let shown = newest_sent(&log, None);
    assert_eq!(shown.lines.len(), MOST_LINES);
    assert!(shown.lines.iter().all(|line| line.len() == 1_023));
}

/// INV-1, D-86: the domain is the person's own when it is a personal one that names them and nobody else;
/// while nobody said who is in it, it is not.
#[test]
fn only_a_personal_domain_that_names_the_person_alone_is_their_own() {
    let person = |id: &str, me: bool| DomainMemberVm {
        actor_id: id.to_owned(),
        name: id.to_owned(),
        me,
    };
    let (ada, ben) = (person("ada", true), person("ben", false));
    let own = |kind: DomainKind, members: Option<Vec<DomainMemberVm>>| {
        let mut domain = one_domain(kind);
        domain.members = members;
        domain.is_own()
    };
    assert!(own(DomainKind::Personal, Some(vec![ada.clone()])));
    for members in [
        None,
        Some(vec![]),
        Some(vec![ben.clone()]),
        Some(vec![ada.clone(), ben]),
    ] {
        assert!(!own(DomainKind::Personal, members.clone()), "{members:?}");
    }
    for kind in [DomainKind::Group, DomainKind::General] {
        assert!(!own(kind, Some(vec![ada.clone()])), "{kind:?}");
    }
}

fn one_domain(kind: DomainKind) -> DomainVm {
    let view: DomainsVm = serde_json::from_value(serde_json::json!({
        "state": "current", "readAtMs": 1, "left": [],
        "domains": [{"name": "alpha", "displayName": "Alpha", "kind": kind, "members": null}]
    }))
    .expect("a view");
    view.domains.into_iter().next().expect("one")
}
