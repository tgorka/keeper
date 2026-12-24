//! Validation and projection of module shell contributions.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use keeper_runtime_api::{
    ActionContribution, Manifest, RegistryCategoryVm, RegistryFillVm, RegistryPanelKindVm,
    RegistrySectionVm, RegistrySlotVm, RegistryViewVm, ShellRegistryVm,
};

use crate::error::StartError;

/// The module that hosts views and settings categories.
pub(crate) const HOST: &str = "app";

#[derive(Default)]
struct SeenIds<'a> {
    views: BTreeSet<&'a str>,
    categories: BTreeSet<&'a str>,
    sections: BTreeSet<&'a str>,
    actions: BTreeSet<&'a str>,
    panel_kinds: BTreeSet<&'a str>,
    slots: BTreeSet<&'a str>,
    fills: BTreeSet<&'a str>,
}

/// FR-E124-2: refuse a malformed declaration.
///
/// `present` holds every present module's manifest keyed by id; `reserved` lists
/// action ids the binary's own palette holds.
pub(crate) fn check(
    present: &BTreeMap<&'static str, Manifest>,
    reserved: &[String],
) -> Result<(), StartError> {
    let reserved_set: BTreeSet<&str> = reserved.iter().map(String::as_str).collect();
    let mut seen = SeenIds::default();

    for (&module, manifest) in present {
        check_module(module, manifest, &reserved_set, &mut seen)?;
    }
    check_sections(present, &seen.categories)?;
    check_feature_slots(present)?;
    check_fills(present)?;
    crate::command_check::check(present)?;
    Ok(())
}

/// The present contributions as one view model, in host order.
pub(crate) fn registry(present: &BTreeMap<&'static str, Manifest>) -> ShellRegistryVm {
    let view_order: &[&str] = present
        .get(HOST)
        .map_or(&[], |m| m.contributions.view_order);
    let category_order: &[&str] = present
        .get(HOST)
        .map_or(&[], |m| m.contributions.category_order);

    let mut views = Vec::new();
    let mut sections_by_category: BTreeMap<&'static str, Vec<RegistrySectionVm>> = BTreeMap::new();
    let mut panel_kinds = Vec::new();
    let mut fills_by_slot: BTreeMap<&'static str, Vec<RegistryFillVm>> = BTreeMap::new();

    for (&module, manifest) in present {
        let contrib = manifest.contributions;

        for view in contrib.views {
            views.push(RegistryViewVm {
                id: view.id.to_owned(),
                module: module.to_owned(),
                title: view.title.to_owned(),
                icon: view.icon.to_owned(),
                component: view.component.map(str::to_owned),
                document_area: view.document_area,
                condition: view.condition,
                web: view.web,
            });
        }

        for section in contrib.sections {
            sections_by_category
                .entry(section.category)
                .or_default()
                .push(RegistrySectionVm {
                    id: section.id.to_owned(),
                    module: module.to_owned(),
                    component: section.component.to_owned(),
                    condition: section.condition,
                });
        }

        for kind in contrib.panel_kinds {
            panel_kinds.push(RegistryPanelKindVm {
                id: kind.id.to_owned(),
                module: module.to_owned(),
                fallback_name: kind.fallback_name.map(str::to_owned),
                component: kind.component.map(str::to_owned),
            });
        }

        for fill in contrib.fills {
            fills_by_slot
                .entry(fill.slot)
                .or_default()
                .push(RegistryFillVm {
                    id: fill.id.to_owned(),
                    module: module.to_owned(),
                    component: fill.component.to_owned(),
                    condition: fill.condition,
                });
        }
    }

    let mut categories = Vec::new();
    let mut slots = Vec::new();

    for (&module, manifest) in present {
        let contrib = manifest.contributions;

        for cat in contrib.categories {
            let sections = sections_by_category.remove(cat.id).unwrap_or_default();
            let sections = host_order(sections, cat.sections, |s| s.id.as_str());
            categories.push(RegistryCategoryVm {
                id: cat.id.to_owned(),
                module: module.to_owned(),
                title: cat.title.to_owned(),
                sections,
            });
        }

        for slot in contrib.slots {
            let fills = fills_by_slot.remove(slot.id).unwrap_or_default();
            let fills = host_order(fills, slot.order, |f| f.id.as_str());
            slots.push(RegistrySlotVm {
                id: slot.id.to_owned(),
                module: module.to_owned(),
                fills,
            });
        }
    }

    let views = host_order(views, view_order, |v| v.id.as_str());
    let categories = host_order(categories, category_order, |c| c.id.as_str());
    slots.sort_by(|a, b| a.id.cmp(&b.id));

    ShellRegistryVm {
        views,
        categories,
        panel_kinds,
        slots,
        commands: crate::command_check::project(present),
    }
}

/// Every present module's contributed actions, in module order then declaration order.
pub(crate) fn actions(
    present: &BTreeMap<&'static str, Manifest>,
) -> Vec<&'static ActionContribution> {
    present
        .values()
        .flat_map(|manifest| manifest.contributions.actions.iter())
        .collect()
}

fn check_module(
    module: &'static str,
    manifest: &Manifest,
    reserved: &BTreeSet<&str>,
    seen: &mut SeenIds<'static>,
) -> Result<(), StartError> {
    let contrib = manifest.contributions;

    if module != HOST {
        if !contrib.view_order.is_empty() {
            return Err(StartError::ForeignHostList {
                module: module.to_owned(),
                list: "views",
            });
        }
        if !contrib.category_order.is_empty() {
            return Err(StartError::ForeignHostList {
                module: module.to_owned(),
                list: "settings categories",
            });
        }
    }

    check_order_unique(module, || "views".to_owned(), contrib.view_order)?;
    check_order_unique(
        module,
        || "settings categories".to_owned(),
        contrib.category_order,
    )?;

    for view in contrib.views {
        record_id(&mut seen.views, module, "view", view.id)?;
    }

    for category in contrib.categories {
        record_id(
            &mut seen.categories,
            module,
            "settings category",
            category.id,
        )?;
        check_order_unique(
            module,
            || format!("settings category {}", category.id),
            category.sections,
        )?;
    }

    for section in contrib.sections {
        record_id(&mut seen.sections, module, "settings section", section.id)?;
    }

    for action in contrib.actions {
        record_id(&mut seen.actions, module, "action", action.id)?;
        if reserved.contains(action.id) {
            return Err(StartError::ReservedAction {
                module: module.to_owned(),
                id: action.id.to_owned(),
            });
        }
    }

    for panel_kind in contrib.panel_kinds {
        record_id(&mut seen.panel_kinds, module, "panel kind", panel_kind.id)?;
    }

    for slot in contrib.slots {
        if !valid_slot_id(module, slot.id) {
            return Err(StartError::BadSlotId {
                module: module.to_owned(),
                id: slot.id.to_owned(),
            });
        }
        record_id(&mut seen.slots, module, "slot", slot.id)?;
        check_order_unique(module, || format!("slot {}", slot.id), slot.order)?;
    }

    for fill in contrib.fills {
        record_id(&mut seen.fills, module, "fill", fill.id)?;
    }

    Ok(())
}

fn check_sections(
    present: &BTreeMap<&'static str, Manifest>,
    categories: &BTreeSet<&'static str>,
) -> Result<(), StartError> {
    for (&module, manifest) in present {
        for section in manifest.contributions.sections {
            if !categories.contains(section.category) {
                return Err(StartError::UnknownCategory {
                    module: module.to_owned(),
                    section: section.id.to_owned(),
                    category: section.category.to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// The `app` module declares today's interface on behalf of features that are
/// not modules (MA/AD-10), so a slot it declares may be hosted by one of them:
/// `files/selection-actions/v1` is the Files pane's place, declared by `app`.
/// Such a host must not be another present module's id, or one place would
/// have two owners.
fn check_feature_slots(present: &BTreeMap<&'static str, Manifest>) -> Result<(), StartError> {
    let Some(app) = present.get(HOST) else {
        return Ok(());
    };
    for slot in app.contributions.slots {
        let host = slot_prefix(slot.id);
        if host != HOST && present.contains_key(host) {
            return Err(StartError::BadSlotId {
                module: HOST.to_owned(),
                id: slot.id.to_owned(),
            });
        }
    }
    Ok(())
}

/// The first segment of a slot id: the module, or the `app` module's feature,
/// that hosts it.
fn slot_prefix(slot: &str) -> &str {
    slot.split_once('/').map_or(slot, |(h, _)| h)
}

/// Whether `host` may prefix a slot `module` declares: its own id, or for `app`
/// a feature directory's name (lowercase letters and digits, a letter first).
fn may_host(module: &str, host: &str) -> bool {
    host == module
        || (module == HOST
            && host.starts_with(|c: char| c.is_ascii_lowercase())
            && host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// The module that hosts `slot`: its prefix, unless the prefix names no present
/// module and `app` declares the slot for one of its features.
fn slot_host<'a>(present: &BTreeMap<&'static str, Manifest>, slot: &'a str) -> &'a str {
    let prefix = slot_prefix(slot);
    let app_declares = present
        .get(HOST)
        .is_some_and(|app| app.contributions.slots.iter().any(|decl| decl.id == slot));
    if !present.contains_key(prefix) && app_declares {
        HOST
    } else {
        prefix
    }
}

fn check_fills(present: &BTreeMap<&'static str, Manifest>) -> Result<(), StartError> {
    for (&module, manifest) in present {
        for fill in manifest.contributions.fills {
            let host = slot_host(present, fill.slot);
            let host_manifest = if host == module {
                manifest
            } else {
                if !manifest.requires.iter().any(|req| req.module == host) {
                    return Err(StartError::UnlistedSlotHost {
                        module: module.to_owned(),
                        fill: fill.id.to_owned(),
                        slot: fill.slot.to_owned(),
                    });
                }
                let Some(host_manifest) = present.get(host) else {
                    continue;
                };
                host_manifest
            };
            if !host_manifest
                .contributions
                .slots
                .iter()
                .any(|slot| slot.id == fill.slot)
            {
                return Err(StartError::UndeclaredSlot {
                    module: module.to_owned(),
                    fill: fill.id.to_owned(),
                    slot: fill.slot.to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn record_id<'a>(
    seen: &mut BTreeSet<&'a str>,
    module: &str,
    kind: &'static str,
    id: &'a str,
) -> Result<(), StartError> {
    if !seen.insert(id) {
        return Err(StartError::DuplicateContribution {
            module: module.to_owned(),
            kind,
            id: id.to_owned(),
        });
    }
    Ok(())
}

fn check_order_unique(
    module: &str,
    list: impl FnOnce() -> String,
    order: &[&str],
) -> Result<(), StartError> {
    let mut seen = BTreeSet::new();
    for &entry in order {
        if !seen.insert(entry) {
            return Err(StartError::DuplicateOrderEntry {
                module: module.to_owned(),
                list: list(),
                id: entry.to_owned(),
            });
        }
    }
    Ok(())
}

fn valid_slot_id(module: &str, id: &str) -> bool {
    let mut parts = id.split('/');
    let (Some(host), Some(place), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if !may_host(module, host) || place.is_empty() {
        return false;
    }
    let Some(digits) = version.strip_prefix('v') else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn host_order<T>(mut items: Vec<T>, order: &[&str], id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut positions = BTreeMap::new();
    for (index, &name) in order.iter().enumerate() {
        positions.entry(name).or_insert(index);
    }
    items.sort_by(|a, b| {
        let a_id = id(a);
        let b_id = id(b);
        match (positions.get(a_id), positions.get(b_id)) {
            (Some(a_pos), Some(b_pos)) => a_pos.cmp(b_pos),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a_id.cmp(b_id),
        }
    });
    items
}
