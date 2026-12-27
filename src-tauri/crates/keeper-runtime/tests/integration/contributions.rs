use std::sync::Arc;

use keeper_runtime::{app_module, AppInfo, Runtime, StartError};
use keeper_runtime_api::{
    ActionContribution, Bindings, Condition, Contributions, DocumentArea, Manifest, Module,
    Requirement, SettingsSectionContribution, SlotDecl, SlotFill, ViewContribution,
};

struct Contributor {
    id: &'static str,
    requires: &'static [Requirement],
    contributions: &'static Contributions,
}

impl Module for Contributor {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id,
            requires: self.requires,
            operations: &[],
            contributions: self.contributions,
        }
    }

    fn bind(&self, _bindings: &mut Bindings) {}
}

fn contributor(
    id: &'static str,
    requires: &'static [Requirement],
    contributions: &'static Contributions,
) -> Arc<dyn Module> {
    Arc::new(Contributor {
        id,
        requires,
        contributions,
    })
}

fn info(reserved: &[&str]) -> AppInfo {
    AppInfo {
        version: "0.12.0".into(),
        build: "test".into(),
        snapshot_digest: "0000".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: reserved.iter().copied().map(String::from).collect(),
    }
}

fn refused(modules: Vec<Arc<dyn Module>>, reserved: &[&str]) -> StartError {
    match Runtime::build(info(reserved), modules) {
        Err(err) => err,
        Ok(_) => panic!("expected Runtime::build to refuse malformed contributions"),
    }
}

const fn view(id: &'static str) -> ViewContribution {
    ViewContribution {
        id,
        title: "T",
        icon: "i",
        component: None,
        document_area: DocumentArea::None,
        condition: Condition::ALWAYS,
        web: false,
    }
}

const fn fill(id: &'static str, slot: &'static str) -> SlotFill {
    SlotFill {
        id,
        slot,
        component: id,
        condition: Condition::ALWAYS,
    }
}

const fn action(id: &'static str) -> ActionContribution {
    ActionContribution {
        id,
        title: "T",
        category: "Extra",
        keywords: &[],
        shortcut: None,
        requires_open_chat: false,
        toggle_group: None,
        condition: Condition::ALWAYS,
    }
}

const REQUIRE_HOST: &[Requirement] = &[Requirement {
    module: "host",
    optional: false,
}];

#[test]
fn two_views_with_one_id_refuse() {
    static SHARED_VIEW: Contributions = Contributions {
        views: &[view("shared")],
        ..Contributions::NONE
    };

    let err = refused(
        vec![
            contributor("alpha", &[], &SHARED_VIEW),
            contributor("beta", &[], &SHARED_VIEW),
        ],
        &[],
    );

    assert_eq!(
        err,
        StartError::DuplicateContribution {
            module: "beta".into(),
            kind: "view",
            id: "shared".into(),
        }
    );
}

#[test]
fn a_host_order_list_naming_one_id_twice_refuses() {
    static DUP_VIEW_ORDER: Contributions = Contributions {
        view_order: &["a", "b", "a"],
        views: &[view("a"), view("b")],
        ..Contributions::NONE
    };
    static DUP_SLOT_ORDER: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "host/rail/v1",
            agents: false,
            order: &["x", "x"],
        }],
        ..Contributions::NONE
    };

    let err = refused(vec![contributor("app", &[], &DUP_VIEW_ORDER)], &[]);
    assert_eq!(
        err,
        StartError::DuplicateOrderEntry {
            module: "app".into(),
            list: "views".into(),
            id: "a".into(),
        }
    );

    let err = refused(vec![contributor("host", &[], &DUP_SLOT_ORDER)], &[]);
    assert_eq!(
        err,
        StartError::DuplicateOrderEntry {
            module: "host".into(),
            list: "slot host/rail/v1".into(),
            id: "x".into(),
        }
    );
}

#[test]
fn a_section_in_an_unknown_category_refuses() {
    static UNKNOWN_CATEGORY: Contributions = Contributions {
        sections: &[SettingsSectionContribution {
            id: "alpha-section",
            category: "nowhere",
            component: "alpha-section",
            condition: Condition::ALWAYS,
        }],
        ..Contributions::NONE
    };
    static KNOWN_CATEGORY: Contributions = Contributions {
        sections: &[SettingsSectionContribution {
            id: "alpha-section",
            category: "advanced",
            component: "alpha-section",
            condition: Condition::ALWAYS,
        }],
        ..Contributions::NONE
    };

    let err = refused(
        vec![app_module(), contributor("alpha", &[], &UNKNOWN_CATEGORY)],
        &[],
    );
    assert_eq!(
        err,
        StartError::UnknownCategory {
            module: "alpha".into(),
            section: "alpha-section".into(),
            category: "nowhere".into(),
        }
    );

    let (runtime, _dispatcher) = Runtime::build(
        info(&[]),
        vec![app_module(), contributor("alpha", &[], &KNOWN_CATEGORY)],
    )
    .expect("section targeting an app category should start");
    let advanced = runtime
        .shell_registry()
        .categories
        .into_iter()
        .find(|category| category.id == "advanced")
        .expect("app declares the advanced category");
    assert!(advanced
        .sections
        .iter()
        .any(|section| section.id == "alpha-section" && section.module == "alpha"));
}

#[test]
fn a_fill_of_an_undeclared_slot_of_a_required_host_refuses() {
    static HOST: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "host/rail/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };
    static GUEST: Contributions = Contributions {
        fills: &[fill("guest-fill", "host/other/v1")],
        ..Contributions::NONE
    };

    let err = refused(
        vec![
            contributor("host", &[], &HOST),
            contributor("guest", REQUIRE_HOST, &GUEST),
        ],
        &[],
    );

    assert_eq!(
        err,
        StartError::UndeclaredSlot {
            module: "guest".into(),
            fill: "guest-fill".into(),
            slot: "host/other/v1".into(),
        }
    );
}

#[test]
fn a_fill_of_an_unlisted_module_refuses() {
    static HOST: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "host/rail/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };
    static GUEST: Contributions = Contributions {
        fills: &[fill("guest-fill", "host/rail/v1")],
        ..Contributions::NONE
    };

    let err = refused(
        vec![
            contributor("host", &[], &HOST),
            contributor("guest", &[], &GUEST),
        ],
        &[],
    );

    assert_eq!(
        err,
        StartError::UnlistedSlotHost {
            module: "guest".into(),
            fill: "guest-fill".into(),
            slot: "host/rail/v1".into(),
        }
    );
}

#[test]
fn a_reserved_or_foreign_action_refuses() {
    static RESERVED_ACTION: Contributions = Contributions {
        actions: &[action("open-inbox")],
        ..Contributions::NONE
    };
    static SHARED_ACTION: Contributions = Contributions {
        actions: &[action("share")],
        ..Contributions::NONE
    };

    let err = refused(
        vec![contributor("alpha", &[], &RESERVED_ACTION)],
        &["open-inbox"],
    );
    assert_eq!(
        err,
        StartError::ReservedAction {
            module: "alpha".into(),
            id: "open-inbox".into(),
        }
    );

    let err = refused(
        vec![
            contributor("alpha", &[], &SHARED_ACTION),
            contributor("beta", &[], &SHARED_ACTION),
        ],
        &[],
    );
    assert_eq!(
        err,
        StartError::DuplicateContribution {
            module: "beta".into(),
            kind: "action",
            id: "share".into(),
        }
    );
}

#[test]
fn a_fill_for_an_optional_absent_host_is_dropped() {
    const OPTIONAL_HOST: &[Requirement] = &[Requirement {
        module: "host",
        optional: true,
    }];
    static GUEST: Contributions = Contributions {
        fills: &[fill("guest-fill", "host/rail/v1")],
        ..Contributions::NONE
    };

    let (runtime, _dispatcher) =
        Runtime::build(info(&[]), vec![contributor("guest", OPTIONAL_HOST, &GUEST)])
            .expect("fill for an optional absent host should be dropped");

    assert!(runtime.shell_registry().slots.is_empty());
}

#[test]
fn unnamed_fills_follow_the_named_ones_by_id() {
    static HOST: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "host/rail/v1",
            agents: false,
            order: &["zeta"],
        }],
        ..Contributions::NONE
    };
    static GUEST: Contributions = Contributions {
        fills: &[
            fill("beta", "host/rail/v1"),
            fill("zeta", "host/rail/v1"),
            fill("alpha", "host/rail/v1"),
        ],
        ..Contributions::NONE
    };

    let (runtime, _dispatcher) = Runtime::build(
        info(&[]),
        vec![
            contributor("host", &[], &HOST),
            contributor("guest", REQUIRE_HOST, &GUEST),
        ],
    )
    .expect("ordered and unnamed fills should start");

    let registry = runtime.shell_registry();
    assert_eq!(registry.slots.len(), 1);
    let slot = &registry.slots[0];
    let fill_ids: Vec<&str> = slot.fills.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(fill_ids, ["zeta", "alpha", "beta"]);
    assert!(slot.fills.iter().all(|entry| entry.module == "guest"));
}

#[test]
fn a_bad_slot_id_refuses() {
    static WRONG_HOST: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "other/rail/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };
    static BAD_VERSION: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "host/rail/1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };

    let err = refused(vec![contributor("host", &[], &WRONG_HOST)], &[]);
    assert_eq!(
        err,
        StartError::BadSlotId {
            module: "host".into(),
            id: "other/rail/v1".into(),
        }
    );

    let err = refused(vec![contributor("host", &[], &BAD_VERSION)], &[]);
    assert_eq!(
        err,
        StartError::BadSlotId {
            module: "host".into(),
            id: "host/rail/1".into(),
        }
    );
}

#[test]
fn only_app_hosts_views() {
    static FOREIGN_VIEWS: Contributions = Contributions {
        view_order: &["x"],
        ..Contributions::NONE
    };

    let err = refused(vec![contributor("alpha", &[], &FOREIGN_VIEWS)], &[]);
    assert_eq!(
        err,
        StartError::ForeignHostList {
            module: "alpha".into(),
            list: "views",
        }
    );
}

#[test]
fn the_app_module_starts_and_declares_todays_interface() {
    let (runtime, _dispatcher) =
        Runtime::build(info(&["open-inbox"]), vec![app_module()]).expect("app module should start");

    let registry = runtime.shell_registry();
    assert_eq!(registry.views.len(), 14);
    let first_three: Vec<&str> = registry
        .views
        .iter()
        .take(3)
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(first_three, ["home", "inbox", "archive"]);
    assert_eq!(
        registry.views.last().map(|entry| entry.id.as_str()),
        Some("settings")
    );

    assert_eq!(registry.categories.len(), 10);
    let total_sections: usize = registry
        .categories
        .iter()
        .map(|category| category.sections.len())
        .sum();
    assert_eq!(total_sections, 29);

    let panel_kind_ids: Vec<&str> = registry
        .panel_kinds
        .iter()
        .map(|kind| kind.id.as_str())
        .collect();
    assert_eq!(panel_kind_ids, ["note", "file", "recording"]);

    let action_ids: Vec<&str> = runtime
        .actions()
        .into_iter()
        .map(|action| action.id)
        .collect();
    assert_eq!(
        action_ids,
        [
            "open-home",
            "open-agents",
            "open-sync",
            "open-files",
            "open-notes",
            "open-keeperbook",
            "open-graph",
            "open-settings",
        ]
    );
}

#[test]
fn contributed_actions_are_listed() {
    static ALPHA_ACTION: Contributions = Contributions {
        actions: &[action("alpha-do")],
        ..Contributions::NONE
    };

    let (runtime, _dispatcher) =
        Runtime::build(info(&[]), vec![contributor("alpha", &[], &ALPHA_ACTION)])
            .expect("module contributing an action should start");

    let action_ids: Vec<&str> = runtime
        .actions()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(action_ids, ["alpha-do"]);
}

#[test]
fn the_app_module_declares_a_slot_its_feature_hosts() {
    static APP: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "files/rail/v1",
            agents: false,
            order: &[],
        }],
        fills: &[fill("notes.rail", "files/rail/v1")],
        ..Contributions::NONE
    };

    let (runtime, _dispatcher) = Runtime::build(info(&[]), vec![contributor("app", &[], &APP)])
        .expect("app may declare a slot one of its features hosts");

    let registry = runtime.shell_registry();
    assert_eq!(registry.slots.len(), 1);
    assert_eq!(registry.slots[0].id, "files/rail/v1");
    assert_eq!(registry.slots[0].module, "app");
    let fill_ids: Vec<&str> = registry.slots[0]
        .fills
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(fill_ids, ["notes.rail"]);
}

#[test]
fn the_app_module_cannot_declare_a_slot_another_module_hosts() {
    static APP: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "guest/rail/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };
    static BAD_FEATURE: Contributions = Contributions {
        slots: &[SlotDecl {
            id: "Files/rail/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };

    let err = refused(
        vec![
            contributor("app", &[], &APP),
            contributor("guest", &[], &Contributions::NONE),
        ],
        &[],
    );
    assert_eq!(
        err,
        StartError::BadSlotId {
            module: "app".into(),
            id: "guest/rail/v1".into(),
        }
    );

    let err = refused(vec![contributor("app", &[], &BAD_FEATURE)], &[]);
    assert_eq!(
        err,
        StartError::BadSlotId {
            module: "app".into(),
            id: "Files/rail/v1".into(),
        }
    );
}
