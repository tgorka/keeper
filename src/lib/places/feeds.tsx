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
import { Slot } from "@/components/layout/slot";
import {
  moduleOf,
  NODE_CREATE_SLOT,
  NODE_SLOTS,
  NODE_VIEW_SLOT,
  type NodeSlotProps,
} from "@/lib/contributions/nodes";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import { presentFills, useShellRegistry } from "@/lib/stores/shell-registry";
import { keptPlaces } from "./kept";
import { ACTIVITY_SIGN, COMPANION_SIGN, laterFeed, PEOPLE_SIGN } from "./later";
import { MessagesPlace } from "./messages";
import { useModuleNodes } from "./module-nodes";
import { NotificationsPlace } from "./notifications";
import { SettingsPlace } from "./settings";
import { SyncPlace } from "./sync";
import { WindowsPlace } from "./windows";

/** What was seen is kept with the pins: the one feed that writes there. */
function KeptNotificationsPlace() {
  return <NotificationsPlace kept={keptPlaces} />;
}

/** Whether the companion is on; where the switch could not be read its feed asks on by itself. */
function useCompanionWanted(): boolean {
  const on = useCompanion((s) => s.on);
  const [asked, setAsked] = useState(false);
  useEffect(() => {
    if (on === null) void lookAtCompanion().finally(() => setAsked(true));
  }, [on]);
  return on ?? asked;
}

/** The code of these comes once the map has drawn. */
export const LateCompanionPlace = laterFeed(
  COMPANION_SIGN,
  async () => ({ default: (await import("./companion")).CompanionPlace }),
  useCompanionWanted,
);
const LatePeoplePlace = laterFeed(PEOPLE_SIGN, async () => ({
  default: (await import("./people")).PeoplePlace,
}));
const LateActivityPlace = laterFeed(ACTIVITY_SIGN, async () => ({
  default: (await import("./activity")).ActivityPlace,
}));

/** The places that are no module yet. Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly (readonly [string, ComponentType])[] = [
  ["messages", MessagesPlace],
  ["companion", LateCompanionPlace],
  ["people", LatePeoplePlace],
  ["settings", SettingsPlace],
  ["notifications", KeptNotificationsPlace],
  ["sync", SyncPlace],
  ["activity", LateActivityPlace],
  ["windows", WindowsPlace],
];

const NONE: NodeSlotProps["at"] = [];

/** What stands on a module's nodes as data. */
const MOUNTED = [NODE_VIEW_SLOT, NODE_CREATE_SLOT];

/**
 * What each module says on its nodes: a view for each module a present fill is called after, and
 * beside it what the module can make new there, which the view puts on the stone.
 */
export function ModuleViews() {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const modules = useMemo(() => {
    const views = presentFills(registry, capabilities, NODE_VIEW_SLOT);
    return [...new Set(views.map(({ id }) => moduleOf(id)))];
  }, [registry, capabilities]);
  const nodes = useModuleNodes(modules);
  return modules.flatMap((module) =>
    MOUNTED.map((slot) => (
      <Slot<NodeSlotProps>
        key={`${module} ${slot}`}
        id={slot}
        fills={NODE_SLOTS[slot]}
        only={({ id }) => moduleOf(id) === module}
        props={{ module, space: "stone", settings: NONE, at: nodes.get(module) ?? NONE }}
      />
    )),
  );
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
