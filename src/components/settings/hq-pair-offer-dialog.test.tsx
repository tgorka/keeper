/**
 * Standalone pairing-offer confirmation dialog (E01-REQ-12):
 * - Opens over any screen (including a failed River map) without switching primaryView to Settings.
 * - Subscribes to `hqStatusSubscribe` while open, accepts via `hqPairOfferAccept`, dismisses via
 *   `hqPairOfferDismiss`, surfaces IPC errors via `role="alert"`, and closes cleanly when the
 *   offer ends.
 * - Stays lazily imported in `App.tsx` (0 static imports).
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  HqPairOfferDialog,
  PAIR_OFFER_ACCEPT,
  PAIR_OFFER_CLOSE,
  PAIR_OFFER_DISMISS,
  PAIR_OFFER_TITLE,
} from "@/components/settings/hq-pair-offer-dialog";
import { DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { JOURNEY_FAILED_SENTENCE } from "@/lib/contributions/journey-view";
import type { HqStatusVm } from "@/lib/ipc/client";
import {
  hqPairOfferAccept,
  hqPairOfferDismiss,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import { hqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => {}),
  hqPairOfferAccept: vi.fn(),
  hqPairOfferDismiss: vi.fn(),
  uiOpenFilesInWindowGet: vi.fn(async () => false),
}));

vi.mock("@/components/graph-journey/river-view", () => {
  throw new Error("map chunk failed");
});

vi.mock("@/lib/places/feeds", () => ({
  default: () => null,
  PhonePlaceFeeds: () => null,
}));

const NO_SERVER: HqStatusVm = {
  server: null,
  phase: "noServer",
  sentence: "No server is set.",
  device: null,
  databases: [],
  waitingHere: 0,
  devices: [],
  offer: null,
  signIn: { state: "unavailable", sentence: null, namePending: false },
};

let pushStatus: (status: HqStatusVm) => void = () => {};

beforeEach(() => {
  vi.clearAllMocks();
  hqPairOfferStore.getState().close();
  primaryViewStore.setState({ view: RIVER_VIEW });
  vi.mocked(hqStatusSubscribe).mockImplementation(async (onStatus) => {
    pushStatus = onStatus;
    onStatus({ ...NO_SERVER, offer: "https://agents.example.org" });
    return "sub-offer-1";
  });
  vi.mocked(hqPairOfferAccept).mockResolvedValue({ ...NO_SERVER, phase: "paired" });
  vi.mocked(hqPairOfferDismiss).mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  hqPairOfferStore.getState().close();
  primaryViewStore.setState({ view: "inbox" });
});

describe("HqPairOfferDialog (E01-REQ-12)", () => {
  it("is lazily imported in App.tsx with no static import", () => {
    const appPath = resolve(dirname(fileURLToPath(import.meta.url)), "../../App.tsx");
    const source = readFileSync(appPath, "utf8");
    expect(source).not.toMatch(
      /^import\s+[\s\S]*?from\s+["']@\/components\/settings\/hq-pair-offer-dialog["']/m,
    );
    expect(source).toMatch(/import\(["']@\/components\/settings\/hq-pair-offer-dialog["']\)/);
  });

  it("shows the live server address, accepts via hqPairOfferAccept, and closes cleanly", async () => {
    let resolveAccept: (value: HqStatusVm) => void = () => {};
    vi.mocked(hqPairOfferAccept).mockImplementation(
      () =>
        new Promise<HqStatusVm>((resolve) => {
          resolveAccept = resolve;
        }),
    );

    hqPairOfferStore.getState().openOffer("https://agents.example.org");
    render(<HqPairOfferDialog />);

    const dialog = await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    expect(dialog).toHaveTextContent("https://agents.example.org");

    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_ACCEPT }));
    expect(hqPairOfferAccept).toHaveBeenCalledTimes(1);

    // Rust's `accept_offer` consumes the offer and publishes `offer: null` before `redeem` settles;
    // the dialog stays mounted while busy rather than closing before the result arrives.
    act(() => pushStatus({ ...NO_SERVER, offer: null }));
    expect(hqPairOfferStore.getState().open).toBe(true);

    await act(async () => resolveAccept({ ...NO_SERVER, phase: "paired" }));
    await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(false));
    expect(hqStatusUnsubscribe).toHaveBeenCalledWith("sub-offer-1");
  });

  it("dismisses via hqPairOfferDismiss and closes cleanly", async () => {
    hqPairOfferStore.getState().openOffer();
    render(<HqPairOfferDialog />);

    const dialog = await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    expect(dialog).toHaveTextContent("https://agents.example.org");

    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_DISMISS }));
    await waitFor(() => expect(hqPairOfferDismiss).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(false));
  });

  it("surfaces an IPC error via role=alert even when Rust clears the consumed offer before rejecting", async () => {
    vi.mocked(hqPairOfferAccept).mockImplementation(async () => {
      pushStatus({ ...NO_SERVER, offer: null });
      throw { code: "internal", message: "That pairing code has expired." };
    });

    hqPairOfferStore.getState().openOffer("https://agents.example.org");
    render(<HqPairOfferDialog />);

    const dialog = await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_ACCEPT }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("That pairing code has expired.");
    expect(hqPairOfferStore.getState().open).toBe(true);
    expect(dialog).toHaveTextContent("https://agents.example.org");

    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_CLOSE }));
    expect(hqPairOfferStore.getState().open).toBe(false);
  });

  it("surfaces a dismiss IPC error via role=alert and leaves the dialog open", async () => {
    vi.mocked(hqPairOfferDismiss).mockRejectedValueOnce({
      code: "internal",
      message: "Could not dismiss pairing request.",
    });

    hqPairOfferStore.getState().openOffer("https://agents.example.org");
    render(<HqPairOfferDialog />);

    const dialog = await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_DISMISS }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Could not dismiss pairing request.",
    );
    expect(hqPairOfferStore.getState().open).toBe(true);
  });

  it("closes cleanly when Rust externally clears status.offer to null", async () => {
    hqPairOfferStore.getState().openOffer("https://agents.example.org");
    render(<HqPairOfferDialog />);

    await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    act(() => pushStatus({ ...NO_SERVER, offer: null }));

    await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(false));
  });

  it("opens over a failed River map without switching primaryView to settings", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    primaryViewStore.setState({ view: RIVER_VIEW });

    render(
      <>
        <DesktopJourneyView />
        <HqPairOfferDialog />
      </>,
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);

    act(() => hqPairOfferStore.getState().openOffer("https://agents.example.org"));

    const dialog = await screen.findByRole("dialog", { name: PAIR_OFFER_TITLE });
    expect(dialog).toHaveTextContent("https://agents.example.org");
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);

    fireEvent.click(within(dialog).getByRole("button", { name: PAIR_OFFER_ACCEPT }));
    await waitFor(() => expect(hqPairOfferAccept).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(false));
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });
});
