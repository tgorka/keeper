/**
 * The features of keeper that have a place on the river map (epic-journey-places, JP/AD-1). Mounted
 * beside the map in keeper's app window, lazily, so no feature's code is in the first chunk or in
 * the map's own.
 *
 * To put a feature on the map: write a component that renders nothing, reads the feature's own hooks
 * and stores, and calls {@link publishPlace} with its `PlaceVm` in an effect (and with `null` when it
 * unmounts or the feature is not here). A feature that is a module, whose nodes say `keeper:module`,
 * is a fill of the registry, bound in `lib/contributions/nodes.tsx`, and {@link ModuleViews} mounts it
 * with those nodes; any other is added to {@link PLACE_FEEDS}. The map is not touched.
 */
import { type ComponentType, useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";
import { useDraftsWanted } from "@/components/approval/own-drafts";
import { Slot } from "@/components/layout/slot";
import {
  moduleOf,
  NODE_CREATE_SLOT,
  NODE_SETTINGS_SLOT,
  NODE_SLOTS,
  NODE_VIEW_SLOT,
  type NodeSlotProps,
} from "@/lib/contributions/nodes";
import { A2UI_PANEL_KIND } from "@/lib/stores/a2ui-transport";
import { useAccountsStore } from "@/lib/stores/accounts";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { hydratePinnedCompanion, usePinnedCompanion } from "@/lib/stores/pinned-companion";
import { usePlatformStore } from "@/lib/stores/platform";
import { panelKindOf, presentFills, useShellRegistry } from "@/lib/stores/shell-registry";
import {
  AGENT_SURFACES_SIGN,
  CHANGES_SIGN,
  COMPANION_SIGN,
  DRAFTS_SIGN,
  laterCode,
  laterFeed,
  MESSAGES_SIGN,
  PEOPLE_SIGN,
  PINNED_COMPANION_SIGN,
  ROOMS_SIGN,
  SETTINGS_SIGN,
  unloadedPlace,
  WINDOWS_SIGN,
  WORKFLOWS_SIGN,
} from "./later";
import { useModuleNodes, useSettingsNodes } from "./module-nodes";
import { areOpen, offerSettings, settingsStore } from "./module-settings";
import { publishPlace } from "./published";

/** Whether the companion is on; where the switch could not be read its feed asks on by itself. */
function useCompanionWanted(): boolean {
  const on = useCompanion((s) => s.on);
  const [asked, setAsked] = useState(false);
  useEffect(() => {
    if (on === null) void lookAtCompanion().finally(() => setAsked(true));
  }, [on]);
  return on ?? asked;
}

function usePinnedCompanionWanted(): boolean {
  const pinned = usePinnedCompanion((s) => s.pinned);
  const hydrated = usePinnedCompanion((s) => s.hydrated);
  useEffect(() => {
    if (!hydrated) void hydratePinnedCompanion();
  }, [hydrated]);
  return pinned !== null;
}

/** Whether there can be a message here: of the chats of an account, or of an agent. */
function useMessagesWanted(): boolean {
  const hidden = useHiddenViews();
  const account = useAccountsStore((s) => s.accounts.length > 0);
  return (account && !hidden.includes("inbox")) || !hidden.includes("agents");
}

/** The code of these comes once the map has drawn. */
export const LateMessagesPlace = laterFeed(
  MESSAGES_SIGN,
  async () => ({ default: (await import("./messages")).MessagesPlace }),
  useMessagesWanted,
);
export const LateCompanionPlace = laterFeed(
  COMPANION_SIGN,
  async () => ({ default: (await import("./companion")).CompanionPlace }),
  useCompanionWanted,
);
export const LatePinnedCompanionPlace = laterFeed(
  PINNED_COMPANION_SIGN,
  async () => ({ default: (await import("./pinned-companion")).PinnedCompanionPlace }),
  usePinnedCompanionWanted,
);
const LatePeoplePlace = laterFeed(PEOPLE_SIGN, async () => ({
  default: (await import("./people")).PeoplePlace,
}));
const LateRoomsPlace = laterFeed(ROOMS_SIGN, async () => ({
  default: (await import("./rooms")).RoomsPlace,
}));
const LateWorkflowsPlace = laterFeed(WORKFLOWS_SIGN, async () => ({
  default: (await import("./workflows")).WorkflowsPlace,
}));
export const LateDraftsPlace = laterFeed(
  DRAFTS_SIGN,
  async () => ({ default: (await import("./drafts")).DraftsPlace }),
  useDraftsWanted,
);
/** Where agents can draw: a phone has no store of their surfaces. */
const useSurfacesWanted = (): boolean =>
  useShellRegistry(({ registry }) => panelKindOf(registry, A2UI_PANEL_KIND) !== undefined);
/** It says nothing until there is a surface, and so nothing while it loads: only that it did not come. */
export const LateSurfacesPlace = laterCode(
  AGENT_SURFACES_SIGN.id,
  async () => ({ default: (await import("./agent-surfaces")).AgentSurfacesPlace }),
  (now, again) => {
    const vm = now === "failed" ? unloadedPlace(AGENT_SURFACES_SIGN, again) : null;
    publishPlace(AGENT_SURFACES_SIGN.id, vm);
  },
  useSurfacesWanted,
);
const useSettingsWanted = (): boolean => !useHiddenViews().includes("settings");
export const LateSettingsPlace = laterFeed(
  SETTINGS_SIGN,
  async () => ({ default: (await import("./settings")).SettingsPlace }),
  useSettingsWanted,
);
/** On a computer: a phone has one window and no command that lists it, and no program that proposes a change. */
const useOnComputer = (): boolean => usePlatformStore((s) => s.disclosure === null);
export const LateWindowsPlace = laterFeed(
  WINDOWS_SIGN,
  async () => ({ default: (await import("./windows")).WindowsPlace }),
  useOnComputer,
);
/** Quiet while it loads: whether a change waits only its own code can ask. */
export const LateChangesPlace = laterFeed(
  CHANGES_SIGN,
  async () => ({ default: (await import("./changes")).ChangesPlace }),
  useOnComputer,
  true,
);

/** The places that are no module yet. Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly (readonly [string, ComponentType])[] = [
  ["messages", LateMessagesPlace],
  ["drafts", LateDraftsPlace],
  ["changes", LateChangesPlace],
  ["rooms", LateRoomsPlace],
  ["companion", LateCompanionPlace],
  ["pinned-companion", LatePinnedCompanionPlace],
  ["workflows", LateWorkflowsPlace],
  ["agent-surfaces", LateSurfacesPlace],
  ["people", LatePeoplePlace],
  ["settings", LateSettingsPlace],
  ["windows", LateWindowsPlace],
];

const NONE: readonly never[] = [];

/** What stands on a module's nodes as data. */
const MOUNTED = [NODE_VIEW_SLOT, NODE_CREATE_SLOT];

/** What `module` has in one slot of a node. */
function Fill({ slot, ...props }: { slot: string } & Omit<NodeSlotProps, "space">) {
  return (
    <Slot<NodeSlotProps>
      id={slot}
      fills={NODE_SLOTS[slot]}
      only={({ id }) => moduleOf(id) === props.module}
      props={{ ...props, space: "stone" }}
    />
  );
}

type Of = Pick<NodeSlotProps, "module" | "at">;

/** A module's settings, from the press that opens them until they are closed. */
function ModuleSettings(props: Of) {
  const open = useStore(settingsStore, (s) => areOpen(s[props.module]));
  return open ? <OpenSettings {...props} /> : null;
}

function OpenSettings(props: Of) {
  return <Fill slot={NODE_SETTINGS_SLOT} settings={useSettingsNodes(props.at)} {...props} />;
}

/**
 * What each module says on its nodes: a view for each module a present fill is called after, and
 * beside it what the module can make new there and its settings, which the view puts on the stone.
 */
export function ModuleViews() {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const [modules, withSettings] = useMemo(
    () =>
      [NODE_VIEW_SLOT, NODE_SETTINGS_SLOT].map((slot) => [
        ...new Set(presentFills(registry, capabilities, slot).map(({ id }) => moduleOf(id))),
      ]),
    [registry, capabilities],
  );
  useEffect(() => offerSettings(withSettings), [withSettings]);
  // The map was closed, and what was open on it with it.
  useEffect(() => () => offerSettings([]), []);
  const nodes = useModuleNodes(modules);
  return modules.flatMap((module) => {
    const at = nodes.get(module) ?? NONE;
    return [
      ...MOUNTED.map((slot) => (
        <Fill key={`${module} ${slot}`} slot={slot} module={module} settings={NONE} at={at} />
      )),
      <ModuleSettings key={`${module} settings`} module={module} at={at} />,
    ];
  });
}

export default function PlaceFeeds() {
  return (
    <>
      <ModuleViews />
      {PLACE_FEEDS.map(([id, Feed]) => (
        <Feed key={id} />
      ))}
    </>
  );
}

/**
 * What says something on the map of a phone and a tablet (D-116): the chats and keeper's own settings. The
 * other features read modules that are not bound there, and would stand on the map only to say so.
 */
export function PhonePlaceFeeds() {
  return (
    <>
      <LateMessagesPlace />
      <LateSettingsPlace />
    </>
  );
}
