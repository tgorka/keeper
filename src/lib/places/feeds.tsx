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
import { Slot } from "@/components/layout/slot";
import {
  moduleOf,
  NODE_CREATE_SLOT,
  NODE_SETTINGS_SLOT,
  NODE_SLOTS,
  NODE_VIEW_SLOT,
  type NodeSlotProps,
} from "@/lib/contributions/nodes";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import { useOpensHere } from "@/lib/stores/companion-inside";
import { hydratePinnedCompanion, usePinnedCompanion } from "@/lib/stores/pinned-companion";
import { presentFills, useShellRegistry } from "@/lib/stores/shell-registry";
import {
  COMPANION_SIGN,
  laterCode,
  laterFeed,
  PEOPLE_SIGN,
  PINNED_COMPANION_SIGN,
  ROOMS_SIGN,
  WORKFLOWS_SIGN,
} from "./later";
import { MessagesPlace } from "./messages";
import { useModuleNodes, useSettingsNodes } from "./module-nodes";
import { areOpen, offerSettings, settingsStore } from "./module-settings";
import { CONVERSATION_PLACE_ID } from "./requested-place";
import { SettingsPlace } from "./settings";
import { WindowsPlace } from "./windows";

/** Whether the companion is on; where the switch could not be read its feed asks on by itself. */
function useCompanionWanted(): boolean {
  const on = useCompanion((s) => s.on);
  const [asked, setAsked] = useState(false);
  useEffect(() => {
    if (on === null) void lookAtCompanion().finally(() => setAsked(true));
  }, [on]);
  return on ?? asked;
}

/** Only where the shell can lay T3 Code's client over the map. */
function useConversationWanted(): boolean {
  const here = useOpensHere();
  const wanted = useCompanionWanted();
  return here && wanted;
}

function usePinnedCompanionWanted(): boolean {
  const pinned = usePinnedCompanion((s) => s.pinned);
  const hydrated = usePinnedCompanion((s) => s.hydrated);
  useEffect(() => {
    if (!hydrated) void hydratePinnedCompanion();
  }, [hydrated]);
  return pinned !== null;
}

/** The code of these comes once the map has drawn. */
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
/** It says nothing while it is on its way: there may be no conversation to say anything of. */
export const LateConversationPlace = laterCode(
  CONVERSATION_PLACE_ID,
  async () => ({ default: (await import("./conversation")).ConversationPlace }),
  () => {},
  useConversationWanted,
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

/** The places that are no module yet. Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly (readonly [string, ComponentType])[] = [
  ["messages", MessagesPlace],
  ["rooms", LateRoomsPlace],
  ["companion", LateCompanionPlace],
  ["conversation", LateConversationPlace],
  ["pinned-companion", LatePinnedCompanionPlace],
  ["workflows", LateWorkflowsPlace],
  ["people", LatePeoplePlace],
  ["settings", SettingsPlace],
  ["windows", WindowsPlace],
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
      <MessagesPlace />
      <SettingsPlace />
    </>
  );
}
