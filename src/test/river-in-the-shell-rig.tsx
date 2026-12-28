/**
 * The real River in the shell's real ground, with a view of keeper's in its real room over it: what the list of all places, the line
 * and the search key are tried on (all-in-river Story 4.1). Drives, places and the views' panes are fixtures; whoever uses this puts
 * `MapInShell` (`map-in-shell.tsx`) in the place of the shell's own binding, `DesktopJourneyView`.
 */
import { act, render, screen, waitFor } from "@testing-library/react";
import { type ReactNode, useEffect, useState } from "react";
import { expect } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { PlacesList } from "@/components/graph-journey/places/places-list";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { useCommandPaletteShortcut } from "@/hooks/use-command-palette-shortcut";
import { Ground } from "@/lib/contributions/ground";
import type { CapabilitiesVm } from "@/lib/ipc/client";
import { publishedStore } from "@/lib/places/published";
import { coverRiver } from "@/lib/places/under-list";
import { useRoom } from "@/lib/room/room";
import { isRoomView } from "@/lib/room/rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore, RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { docFixture, placesFixture, placesPort } from "../../dev/river-places-fixture";
import { homeVm } from "./home-vm";
import { giveShell } from "./map-in-shell";
import { rig, shellWith } from "./river-map-rig";

/** What the view in the room answers when it is asked whether it may go; `null`: nobody asks. */
export const mayLeave: { answer: (() => Promise<boolean>) | null } = { answer: null };

/** The view's step inside itself, which its Back and Escape ask first, as New session's Cancel; `null`: it has none. */
export const innerStep: { take: (() => boolean) | null } = { take: null };

function Pane({ view }: { view: string }) {
  const { beforeLeave, within } = useRoom();
  useEffect(() => within(() => innerStep.take?.() ?? false), [within]);
  const [asked] = useState(() => ({ off: () => {} }));
  return (
    <section
      ref={(on) => {
        asked.off();
        asked.off =
          on === null ? () => {} : beforeLeave(async () => (await mayLeave.answer?.()) ?? true);
      }}
      aria-label={`The pane of ${view}`}
    >
      <textarea aria-label="Words" defaultValue="a sentence that is not finished" />
    </section>
  );
}

/** A view's real pane in the place of the one above, by the view's name. */
let realPanes: Readonly<Record<string, ReactNode>> = {};

function Shell() {
  useCommandPaletteShortcut();
  const view = usePrimaryView();
  const title = view === "inbox" ? "Chats" : view.charAt(0).toUpperCase() + view.slice(1);
  // As the shell has it: Keeperbook's own view and the companion's stand in the map's place.
  if (view !== RIVER_VIEW && !isRoomView(view)) return <section aria-label={`The view ${view}`} />;
  return (
    <Ground
      view={isRoomView(view) ? { id: view, title } : null}
      pane={realPanes[view] ?? <Pane key={view} view={view} />}
    />
  );
}

/** Opens keeper on the River, with `places` on the map and in what the feeds publish. */
export async function inTheShell({
  places = placesFixture(0),
  more = {},
  can = {},
  drives = {},
  gate = { rig },
  panes = {},
}: {
  places?: PlaceVm[];
  more?: Partial<JourneyShell>;
  /** What this device can do beside notes. */
  can?: Partial<CapabilitiesVm>;
  /** What the drives answer, where it is not the fixture's. */
  drives?: Parameters<typeof rig>[0];
  /** Holds the drives' answers back (`gate` of the map's rig). */
  gate?: { rig(options?: Parameters<typeof rig>[0]): unknown };
  panes?: Readonly<Record<string, ReactNode>>;
} = {}) {
  realPanes = panes;
  gate.rig(drives);
  const port = placesPort(places, docFixture(0));
  giveShell({ ...shellWith(port), placesList: async () => PlacesList, coverRiver, ...more });
  publishedStore.setState({ places });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true, ...can },
    hydrated: true,
  });
  homeStore.getState().applyHome(homeVm());
  primaryViewStore.setState({ view: RIVER_VIEW });
  const view = render(<Shell />);
  await screen.findByRole("list", { name: "All drives entries" });
  return { port, view };
}

export const goToView = (view: string) =>
  act(() => primaryViewStore.getState().setView(view as never));
export const roomBox = () => document.querySelector<HTMLElement>(".room");
/** Off to the map: the view is asked first, so it takes a moment. */
export const leaveRoom = async () => {
  goToView("journey");
  await waitFor(() => expect(roomBox()).toBeNull());
};
