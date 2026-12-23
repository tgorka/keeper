/**
 * The features of keeper that have a place on the river map (epic-journey-places, JP/AD-1). Mounted
 * beside the map in keeper's app window, lazily, so no feature's code is in the first chunk or in
 * the map's own.
 *
 * To put a feature on the map: write a component that renders nothing, reads the feature's own hooks
 * and stores, and calls {@link publishPlace} with its `PlaceVm` in an effect (and with `null` when it
 * unmounts or the feature is not here); then add it to {@link PLACE_FEEDS}. The map is not touched.
 */
import { type ComponentType, useEffect, useState } from "react";
import { lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import { ActivityPlace } from "./activity";
import { keptPlaces } from "./kept";
import { COMPANION_SIGN, laterFeed, PEOPLE_SIGN } from "./later";
import { MessagesPlace } from "./messages";
import { NotificationsPlace } from "./notifications";
import { RecordingsPlace } from "./recordings";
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

/** Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly (readonly [string, ComponentType])[] = [
  ["recordings", RecordingsPlace],
  ["messages", MessagesPlace],
  ["companion", LateCompanionPlace],
  ["people", LatePeoplePlace],
  ["settings", SettingsPlace],
  ["notifications", KeptNotificationsPlace],
  ["sync", SyncPlace],
  ["activity", ActivityPlace],
  ["windows", WindowsPlace],
];

export default function PlaceFeeds() {
  return (
    <>
      {PLACE_FEEDS.map(([id, Feed]) => (
        <Feed key={id} />
      ))}
    </>
  );
}
