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

/** Each renders nothing and publishes one place. */
export const PLACE_FEEDS: readonly ComponentType[] = [];

export default function PlaceFeeds() {
  return (
    <>
      {PLACE_FEEDS.map((Feed) => (
        <Feed key={Feed.displayName ?? Feed.name} />
      ))}
    </>
  );
}
