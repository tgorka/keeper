/**
 * The features of keeper that have a place on the river map (epic-journey-places, JP/AD-1). Mounted
 * beside the map in keeper's app window, lazily, so no feature's code is in the first chunk or in
 * the map's own.
 *
 * To put a feature on the map: write a component that renders nothing, reads the feature's own hooks
 * and stores, and calls {@link publishPlace} with its `PlaceVm` in an effect (and with `null` when it
 * unmounts or the feature is not here); then add it to {@link PLACE_FEEDS}. The map is not touched.
 */
import type { ComponentType } from "react";
import { ActivityPlace } from "./activity";
import { CompanionPlace } from "./companion";
import { keptPlaces } from "./kept";
import { MessagesPlace } from "./messages";
import { NotificationsPlace } from "./notifications";
import { PeoplePlace } from "./people";
import { RecordingsPlace } from "./recordings";
import { SettingsPlace } from "./settings";
import { SyncPlace } from "./sync";
import { WindowsPlace } from "./windows";

/** What was seen is kept with the pins: the one feed that writes there. */
function KeptNotificationsPlace() {
  return <NotificationsPlace kept={keptPlaces} />;
}

/** Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly (readonly [string, ComponentType])[] = [
  ["recordings", RecordingsPlace],
  ["messages", MessagesPlace],
  ["companion", CompanionPlace],
  ["people", PeoplePlace],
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
