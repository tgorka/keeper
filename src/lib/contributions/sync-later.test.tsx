/** Sync says that it loads until its code came, which is after the map has drawn (`check:journey-chunks`). */
import { act, render } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { loadingPlace, SYNC_SIGN } from "@/lib/places/later";
import { drawnStore, publishedStore, publishPlace, showPlaces } from "@/lib/places/published";
import { NODE_SLOTS, NODE_VIEW_SLOT } from "./nodes";

const asked = vi.hoisted(() => vi.fn());
vi.mock("@/lib/places/sync", () => {
  asked();
  return {
    SyncPlace: () => {
      publishPlace("sync", { ...loadingPlace(SYNC_SIGN), title: "Came" });
      return null;
    },
  };
});

it("is asked for once the map has drawn, and not before", async () => {
  drawnStore.setState({ drawn: false });
  const Sync = NODE_SLOTS[NODE_VIEW_SLOT]["sync.view"];
  const place = () => publishedStore.getState().places.find(({ id }) => id === "sync");
  render(<Sync module="sync" space="stone" settings={[]} at={[]} />);
  await act(() => new Promise((passed) => setTimeout(passed, 30)));
  expect(asked).not.toHaveBeenCalled();
  expect(place()).toMatchObject({ title: "Sync", reading: { text: "Loading" } });

  act(() => showPlaces([]));
  await vi.waitFor(() => expect(place()?.title).toBe("Came"));
  expect(asked).toHaveBeenCalledTimes(1);
});
