/**
 * Lazy desktop Inspector section "Conversations about this" (story 3.4):
 * empty/partial/disconnected/off states, sorting & project-validated merging, fresh local & linked
 * enrichment without stale label copying, bidi isolation, synchronous masking on invalidation,
 * A->B->A race dropping, single 300 ms busy retry, 250 ms cooldown wait & press revalidation,
 * keyboard navigation & focus preservation, local observation refresh, and allowlisted logging.
 */
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import * as crashReport from "@/lib/crash-report";
import type { AboutOpenContext } from "@/lib/places/about-section";
import {
  DRIVES_CHANGED_EVENT,
  fetchConversationNeighbours,
  resetConversationNeighboursForTest,
  useFullScreenConversationObserver,
} from "@/lib/places/conversation-neighbours";
import {
  type AboutNodeInput,
  type AboutNodeVm,
  type AboutRowVm,
  canOpenVerifiedLiveRow,
  prepareAboutRows,
  readAboutCompanionSnapshot,
} from "@/lib/places/node-about";
import { giveFocusBack } from "@/lib/places/question-focus";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionInsideStore, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  companionMachine,
  companionPage,
  companionProject,
  companionStatus,
  companionThread,
  linkedThread,
} from "../../../dev/companion-fixture";
import {
  ABOUT_BUSY_RETRY_MS,
  ABOUT_COALESCE_MS,
  ABOUT_COOLDOWN_MS,
  ABOUT_DISCONNECTED_NOTE,
  ABOUT_EMPTY_LIMITS,
  ABOUT_EMPTY_TITLE,
  ABOUT_OFF_NOTE,
  ABOUT_OPEN_REFUSAL,
  ABOUT_PARTIAL_NOTE,
  ABOUT_PRESS_BUSY_TRIES,
  ABOUT_STALE_REFUSAL,
  ABOUT_VERIFY_REFUSAL,
  NodeConversations,
} from "./node-conversations";

const TARGET_A = { server: "https://hq.example", domain: "harbor", nodeId: "n-tide" };
const TARGET_B = { server: "https://hq.example", domain: "harbor", nodeId: "n-berth" };
const GUIDE = companionProject("p-guide", "Field guide", "field-guide");

const aboutRow = (id: string, parts: Partial<AboutRowVm> = {}): AboutRowVm => ({
  environmentId: "env-fixture",
  projectId: "p-guide",
  threadId: id,
  title: `Thread ${id}`,
  relation: "about",
  savedNodeId: null,
  live: { state: "idle", needs: null, updatedAtMs: 1_000 },
  ...parts,
});

const aboutVm = (
  rows: AboutRowVm[],
  partial = false,
  revision = 1,
  drivesRevision = 1,
): AboutNodeVm => ({
  rows,
  partial,
  revision,
  drivesRevision,
});

type AboutCall = (input: AboutNodeInput) => Promise<AboutNodeVm>;
type NeighboursCall = (
  input: unknown,
) => Promise<{ nodes: never[]; pulls: never[]; partial: boolean }>;
let aboutCall: ReturnType<typeof vi.fn<AboutCall>>;
let neighboursCall: ReturnType<typeof vi.fn<NeighboursCall>>;

beforeEach(() => {
  resetCompanionForTest(true);
  resetCompanionInsideForTest({ main: true });
  resetConversationNeighboursForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  companionStore.setState({
    on: true,
    status: companionStatus(null),
    active: {
      ...companionPage([
        companionThread("t-local", {
          title: "Live tide review",
          project: GUIDE,
          state: "working",
          updatedAtMs: 5_000,
        }),
      ]),
      environmentId: "env-fixture",
      drivesRevision: 1,
    },
  });
  aboutCall = vi.fn<AboutCall>(async () => aboutVm([]));
  neighboursCall = vi.fn(async () => ({ nodes: [], pulls: [], partial: false }));
  resetCoreClientForTest(
    createCoreClient({
      call: async (operation, input) => {
        if (operation === "companion.about_node") {
          return await aboutCall(input as AboutNodeInput);
        }
        if (operation === "companion.neighbours") {
          return await neighboursCall(input);
        }
        throw new Error(`unexpected operation: ${operation}`);
      },
      watch: async () => 1,
      cancel: async () => {},
      describe: async () => ({
        appVersion: "test",
        catalogueDigest: "",
        moduleDigests: {},
        operations: [],
      }),
    }),
  );
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  resetCoreClientForTest();
  resetConversationNeighboursForTest();
  resetCompanionForTest();
  resetCompanionInsideForTest();
  vi.restoreAllMocks();
});

describe("prepareAboutRows (enrichment, merging, sorting, offline safety)", () => {
  it("sorts About this before Links here, then needs_you -> working -> other live -> saved-only -> newest -> stable tuple", () => {
    const snap = readAboutCompanionSnapshot(companionStore.getState(), "env-fixture");
    const prepared = prepareAboutRows(
      [
        aboutRow("t-link-needs", {
          relation: "links_here",
          live: { state: "needs_you", needs: "approval", updatedAtMs: 9_000 },
        }),
        aboutRow("t-saved-only", { relation: "about", live: null, savedNodeId: "n-s1" }),
        aboutRow("t-idle-old", {
          relation: "about",
          live: { state: "idle", needs: null, updatedAtMs: 2_000 },
        }),
        aboutRow("t-idle-new", {
          relation: "about",
          live: { state: "idle", needs: null, updatedAtMs: 8_000 },
        }),
        aboutRow("t-working", {
          relation: "about",
          live: { state: "working", needs: null, updatedAtMs: 3_000 },
        }),
        aboutRow("t-needs", {
          relation: "about",
          live: { state: "needs_you", needs: "question", updatedAtMs: 1_000 },
        }),
        aboutRow("t-tie-b", {
          relation: "about",
          live: { state: "idle", needs: null, updatedAtMs: 8_000 },
        }),
        aboutRow("t-tie-a", {
          relation: "about",
          live: { state: "idle", needs: null, updatedAtMs: 8_000 },
        }),
      ],
      false,
      snap,
    );

    expect(prepared.rows.map((r) => r.threadId)).toEqual([
      "t-needs",
      "t-working",
      "t-idle-new",
      "t-tie-a",
      "t-tie-b",
      "t-idle-old",
      "t-saved-only",
      "t-link-needs",
    ]);
  });

  it("enriches a saved row from a fresh listed local or linked row only when linked access is on and oldMs is null", () => {
    const birch = companionMachine("env-birch", { label: "Birch\u202Elaptop" });
    const freshLinked = linkedThread(birch, "t-linked", {
      title: "Birch\u202Eplan",
      project: { ...GUIDE, key: "env-birch/p-guide" },
      state: "needs_you",
      needs: "approval",
      updatedAtMs: 9_000,
    });
    const staleBirch = companionMachine("env-stale", {
      label: "Stale box",
      state: "silent",
      heardAtMs: 1_000,
    });
    const staleLinked = linkedThread(staleBirch, "t-stale", {
      title: "Stale live title",
      project: { ...GUIDE, key: "env-stale/p-guide" },
      state: "working",
      updatedAtMs: 9_500,
    });

    companionStore.setState({
      active: {
        ...companionPage([
          companionThread("t-local", {
            title: "Fresh local title",
            project: GUIDE,
            state: "working",
            updatedAtMs: 7_000,
          }),
          freshLinked,
          staleLinked,
        ]),
        environmentId: "env-fixture",
        others: { access: "on", sentence: null },
      },
    });

    const snapOn = readAboutCompanionSnapshot(companionStore.getState(), "env-fixture");
    const withLinkedOn = prepareAboutRows(
      [
        aboutRow("t-local", { title: "Old saved title", live: null, savedNodeId: "n-s-local" }),
        aboutRow("t-linked", {
          environmentId: "env-birch",
          title: "Saved Birch title",
          live: null,
          savedNodeId: "n-s-birch",
        }),
        aboutRow("t-stale", {
          environmentId: "env-stale",
          title: "Saved Stale title",
          live: null,
          savedNodeId: "n-s-stale",
        }),
      ],
      false,
      snapOn,
    );

    const localOut = withLinkedOn.rows.find((r) => r.threadId === "t-local");
    expect(localOut).toMatchObject({
      title: "Fresh local title",
      savedNodeId: "n-s-local",
      live: { state: "working" },
      machineLabel: "This device",
      isLinked: false,
    });

    const linkedOut = withLinkedOn.rows.find((r) => r.threadId === "t-linked");
    expect(linkedOut).toMatchObject({
      title: "Birch\uFFFDplan",
      savedNodeId: "n-s-birch",
      live: { state: "needs_you", needs: "approval" },
      machineLabel: "Birch\uFFFDlaptop",
      machineUntrusted: true,
      isLinked: true,
    });

    // Stale linked row (`oldMs !== null`) must NEVER copy stale live labels onto the saved row.
    const staleOut = withLinkedOn.rows.find((r) => r.threadId === "t-stale");
    expect(staleOut).toMatchObject({
      title: "Saved Stale title",
      savedNodeId: "n-s-stale",
      live: null,
      machineLabel: "Another machine",
      isLinked: false,
    });

    // With linked access turned off, fresh linked row stays saved-only too.
    const prevActive = companionStore.getState().active;
    if (prevActive === null) throw new Error("expected active shelf");
    companionStore.setState({
      active: {
        ...prevActive,
        others: { access: "off", sentence: "1 machine hidden." },
      },
    });
    const snapOff = readAboutCompanionSnapshot(companionStore.getState(), "env-fixture");
    const withLinkedOff = prepareAboutRows(
      [
        aboutRow("t-linked", {
          environmentId: "env-birch",
          title: "Saved Birch title",
          live: null,
          savedNodeId: "n-s-birch",
        }),
      ],
      false,
      snapOff,
    );
    expect(withLinkedOff.rows[0]).toMatchObject({
      title: "Saved Birch title",
      live: null,
      savedNodeId: "n-s-birch",
      machineLabel: "Another machine",
    });
  });

  it("drops live-only and mixed rows when offline, keeps genuine saved-only rows, and never infers This device or allows open from null local environment", () => {
    companionStore.setState({
      on: true,
      status: companionStatus("not_running"),
    });
    const offlineSnap = readAboutCompanionSnapshot(companionStore.getState(), null);
    const offlineOut = prepareAboutRows(
      [
        aboutRow("t-live-only", { live: { state: "working", needs: null, updatedAtMs: 5_000 } }),
        aboutRow("t-mixed", {
          title: "LIVE_TITLE_CANARY_NEVER_SAVED",
          savedNodeId: "n-mixed",
          live: { state: "working", needs: null, updatedAtMs: 5_000 },
        }),
        aboutRow("t-saved", {
          title: "Kept chat",
          savedNodeId: "n-kept",
          live: null,
        }),
      ],
      false,
      offlineSnap,
    );
    expect(offlineOut.droppedMixed).toBe(true);
    expect(offlineOut.partial).toBe(true);
    expect(offlineOut.rows).toHaveLength(1);
    expect(offlineOut.rows[0]).toMatchObject({
      threadId: "t-saved",
      title: "Kept chat",
      live: null,
      savedNodeId: "n-kept",
      machineLabel: null,
    });
    expect(JSON.stringify(offlineOut.rows)).not.toContain("LIVE_TITLE_CANARY_NEVER_SAVED");

    // Connected with unknown localEnvironmentId === null: never labels "This device" and refuses open.
    companionStore.setState({
      on: true,
      status: companionStatus(null),
      active: {
        ...companionPage([
          companionThread("t-local", {
            title: "Live tide review",
            project: GUIDE,
            state: "working",
            updatedAtMs: 5_000,
          }),
        ]),
        environmentId: undefined,
      },
    });
    const unknownEnvSnap = readAboutCompanionSnapshot(companionStore.getState(), null);
    const unknownEnvOut = prepareAboutRows(
      [
        aboutRow("t-local", {
          title: "Unproven env live",
          live: { state: "working", needs: null, updatedAtMs: 5_000 },
        }),
      ],
      false,
      unknownEnvSnap,
    );
    expect(unknownEnvOut.rows).toHaveLength(1);
    expect(unknownEnvOut.rows[0].machineLabel).toBeNull();
    expect(canOpenVerifiedLiveRow(unknownEnvOut.rows[0], companionStore.getState(), null)).toBe(
      false,
    );

    // Connected with known localEnvironmentId, but thread absent from current live listing -> refused open.
    expect(
      canOpenVerifiedLiveRow(
        {
          environmentId: "env-fixture",
          projectId: "p-guide",
          threadId: "t-not-in-listing",
          isLinked: false,
        },
        companionStore.getState(),
        "env-fixture",
      ),
    ).toBe(false);
  });

  it("refuses to attach a saved file when projectId conflicts and marks partial", () => {
    const snap = readAboutCompanionSnapshot(companionStore.getState(), "env-fixture");
    const out = prepareAboutRows(
      [
        aboutRow("t-conflict", { projectId: "p-live", savedNodeId: null }),
        aboutRow("t-conflict", {
          projectId: "p-other",
          savedNodeId: "n-fake",
          live: null,
        }),
      ],
      false,
      snap,
    );
    expect(out.partial).toBe(true);
    expect(out.rows).toHaveLength(1);
    expect(out.rows[0].savedNodeId).toBeNull();
    expect(out.rows[0].projectId).toBe("p-live");
  });
});

describe("NodeConversations UI, freshness, revalidation & keyboard", () => {
  it("renders honest empty copy on non-partial zero, and never labels a partial zero as exhaustive", async () => {
    aboutCall.mockResolvedValueOnce(aboutVm([], false));
    const { rerender } = render(
      <NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />,
    );
    expect(await screen.findByText(ABOUT_EMPTY_TITLE)).toBeInTheDocument();
    expect(screen.getByText(ABOUT_EMPTY_LIMITS)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();

    // Partial zero: must NOT show "No linked conversations found."!
    aboutCall.mockResolvedValueOnce(aboutVm([], true));
    rerender(<NodeConversations target={TARGET_B} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />);
    expect(await screen.findByText(ABOUT_PARTIAL_NOTE)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.queryByText(ABOUT_EMPTY_TITLE)).toBeNull();
  });

  it("shows saved links only when disconnected, and makes zero calls when companion is off", async () => {
    companionStore.setState({
      on: true,
      status: companionStatus("not_running"),
    });
    aboutCall.mockResolvedValueOnce(
      aboutVm([
        aboutRow("t-saved", {
          title: "Kept harbor discussion",
          relation: "links_here",
          savedNodeId: "n-chat-1",
          live: null,
        }),
      ]),
    );
    render(<NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />);
    expect(await screen.findByText(ABOUT_DISCONNECTED_NOTE)).toBeInTheDocument();
    expect(screen.getByText("Kept harbor discussion")).toBeInTheDocument();
    expect(screen.getByText("Links here")).toBeInTheDocument();
    expect(screen.getByText("Saved")).toBeInTheDocument();
    expect(screen.queryByText("This device")).toBeNull();

    // Turning companion off clears private rows immediately and makes zero new calls.
    const callsBefore = aboutCall.mock.calls.length;
    act(() => {
      companionStore.setState({ on: false, status: companionStatus("off") });
    });
    expect(await screen.findByText(ABOUT_OFF_NOTE)).toBeInTheDocument();
    expect(screen.queryByText("Kept harbor discussion")).toBeNull();
    expect(aboutCall).toHaveBeenCalledTimes(callsBefore);
  });

  it("synchronously masks previous rows on invalidation and drops late A response after A->B->A", async () => {
    let resolveFirstA!: (vm: AboutNodeVm) => void;
    let resolveB!: (vm: AboutNodeVm) => void;
    let resolveSecondA!: (vm: AboutNodeVm) => void;
    aboutCall
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveFirstA = r;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveB = r;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveSecondA = r;
          }),
      );

    const { rerender } = render(
      <NodeConversations
        target={TARGET_A}
        graphTick={1}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    expect(aboutCall).toHaveBeenCalledTimes(1);

    // Move to B, then back to A before old A answers.
    rerender(
      <NodeConversations
        target={TARGET_B}
        graphTick={1}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={1}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    expect(aboutCall).toHaveBeenCalledTimes(3);

    // Resolve stale first A and B -> BOTH must be ignored!
    await act(async () => {
      resolveFirstA(aboutVm([aboutRow("t-stale-a", { title: "Stale A row" })]));
      resolveB(aboutVm([aboutRow("t-b", { title: "B row" })]));
      await Promise.resolve();
    });
    expect(screen.queryByText("Stale A row")).toBeNull();
    expect(screen.queryByText("B row")).toBeNull();

    // Resolve current second A -> rendered!
    await act(async () => {
      resolveSecondA(aboutVm([aboutRow("t-fresh-a", { title: "Fresh A row" })]));
      await Promise.resolve();
    });
    expect(screen.getByText("Fresh A row")).toBeInTheDocument();

    // Graph tick synchronously masks previous rows on the exact same render before re-fetching.
    aboutCall.mockImplementationOnce(() => new Promise(() => {}));
    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    expect(screen.queryByText("Fresh A row")).toBeNull();
    expect(screen.getByText("Checking linked conversations…")).toBeInTheDocument();
  });

  it("retries ONCE after 300 ms on neighbours_busy, then shows Retry without polling", async () => {
    vi.useFakeTimers();
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Secret raw message should never be logged",
      retryable: true,
    };
    const reportSpy = vi.spyOn(crashReport, "reportFrontendError");
    aboutCall
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockResolvedValueOnce(aboutVm([aboutRow("t-after-retry", { title: "After manual retry" })]));

    render(<NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);

    // Before 300 ms: no retry yet.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_BUSY_RETRY_MS - 10);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);

    // At 300 ms: single automatic retry fires and also gets busy -> stops and shows Retry.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    expect(screen.getByText(ABOUT_PARTIAL_NOTE)).toBeInTheDocument();
    const retryBtn = screen.getByRole("button", { name: "Retry" });

    // No further polling after waiting 5 seconds.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);

    // Logged error must contain ONLY allowlisted code/reason, never raw message text.
    const logged = reportSpy.mock.calls.map((c) => JSON.stringify(c)).join(" ");
    expect(logged).not.toContain("Secret raw message");

    // Manual Retry succeeds immediately.
    fireEvent.click(retryBtn);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(3);
    expect(screen.getByText("After manual retry")).toBeInTheDocument();
  });

  it("waits out 250 ms cooldown on press, revalidates full tuple/destination, rejects stale without navigation, and opens verified live & saved rows", async () => {
    vi.useFakeTimers();
    const openAboutRow = vi.fn(async () => true);
    const onOpenSavedNode = vi.fn(async () => true);
    const onBeforeOpen = vi.fn(async () => true);
    const onRefuse = vi.fn();

    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });

    aboutCall
      // Initial read
      .mockResolvedValueOnce(aboutVm([liveAndSaved]))
      // Press 1 (live row): revalidation returns STALE / removed row -> refuse, NO open!
      .mockResolvedValueOnce(aboutVm([]))
      // Manual retry restores row
      .mockResolvedValueOnce(aboutVm([liveAndSaved]))
      // Press 2 (live row): revalidation confirms exact tuple -> opens live!
      .mockResolvedValueOnce(aboutVm([liveAndSaved]))
      // Press 3 ("Open saved copy"): revalidation confirms exact savedNodeId -> opens saved node!
      .mockResolvedValueOnce(aboutVm([liveAndSaved]));

    render(
      <NodeConversations
        target={TARGET_A}
        onOpenSavedNode={onOpenSavedNode}
        onRefuse={onRefuse}
        onBeforeOpen={onBeforeOpen}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    const rowBtn = screen.getByRole("button", { name: /^Live tide review/ });
    // Press immediately (within 250 ms cooldown) and double-click -> waits remaining cooldown & ignores duplicate!
    fireEvent.click(rowBtn);
    fireEvent.click(rowBtn);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS - 50);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(onRefuse).toHaveBeenCalledWith(ABOUT_STALE_REFUSAL);
    expect(screen.getByTestId("node-conversations-refusal")).toHaveTextContent(ABOUT_STALE_REFUSAL);

    // Reload via drives-changed or retry; advance past cooldown then verify live open.
    await act(async () => {
      window.dispatchEvent(new Event(DRIVES_CHANGED_EVENT));
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(3);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    fireEvent.click(screen.getByRole("button", { name: /^Live tide review/ }), { detail: 1 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(4);
    expect(onBeforeOpen).toHaveBeenCalledWith(
      expect.objectContaining({
        keyboard: false,
        isCurrent: expect.any(Function),
        onModalFocus: expect.any(Function),
      }),
    );
    expect(openAboutRow).toHaveBeenCalledWith(
      {
        environmentId: "env-fixture",
        threadId: "t-local",
      },
      expect.objectContaining({
        actionId: undefined,
        isCurrent: expect.any(Function),
      }),
    );
    expect(onOpenSavedNode).not.toHaveBeenCalled();

    // Now click the separate "Open saved copy" button after cooldown.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    const savedCopyBtn = screen.getByRole("button", { name: /Open saved copy/ });
    fireEvent.click(savedCopyBtn, { detail: 1 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(5);
    expect(onOpenSavedNode).toHaveBeenCalledWith(
      {
        server: TARGET_A.server,
        domain: TARGET_A.domain,
        nodeId: "n-saved-chat",
      },
      expect.objectContaining({ keyboard: false, isCurrent: expect.any(Function) }),
    );
  });

  describe("a row pressed while keeper is busy", () => {
    const busy = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy",
      retryable: true,
    };
    const openAboutRow = vi.fn(async () => true);
    const onRefuse = vi.fn();
    const pressed = async () => {
      vi.useFakeTimers();
      openAboutRow.mockClear();
      onRefuse.mockClear();
      render(
        <div>
          <button type="button">Elsewhere</button>
          <NodeConversations
            target={TARGET_A}
            onOpenSavedNode={vi.fn()}
            onRefuse={onRefuse}
            openAboutRow={openAboutRow}
          />
        </div>,
      );
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
      });
      const row = screen.getByRole("button", { name: /^Live tide review/ });
      row.focus();
      fireEvent.click(row, { detail: 1 });
    };
    const pass = (ms: number) =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    const listed = () => aboutVm([aboutRow("t-local", { title: "Live tide review" })]);

    it("is verified again and opens once", async () => {
      aboutCall
        .mockResolvedValueOnce(listed())
        .mockRejectedValueOnce(busy)
        .mockRejectedValueOnce(busy)
        .mockResolvedValue(listed());
      await pressed();
      await pass(ABOUT_BUSY_RETRY_MS * 4);
      expect(aboutCall).toHaveBeenCalledTimes(4);
      expect(openAboutRow).toHaveBeenCalledTimes(1);
      expect(onRefuse).not.toHaveBeenCalled();
    });

    it("is refused, and opens nothing, when keeper stays busy", async () => {
      aboutCall.mockResolvedValueOnce(listed()).mockRejectedValue(busy);
      await pressed();
      await pass(ABOUT_BUSY_RETRY_MS * (ABOUT_PRESS_BUSY_TRIES + 3));
      expect(aboutCall).toHaveBeenCalledTimes(2 + ABOUT_PRESS_BUSY_TRIES);
      expect(openAboutRow).not.toHaveBeenCalled();
      expect(onRefuse).toHaveBeenCalledTimes(1);
      expect(onRefuse).toHaveBeenCalledWith(ABOUT_VERIFY_REFUSAL);
    });

    it("opens nothing once the person has gone on meanwhile", async () => {
      aboutCall
        .mockResolvedValueOnce(listed())
        .mockRejectedValueOnce(busy)
        .mockResolvedValue(listed());
      await pressed();
      await pass(ABOUT_COOLDOWN_MS);
      act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
      await pass(ABOUT_BUSY_RETRY_MS * 4);
      expect(openAboutRow).not.toHaveBeenCalled();
      expect(onRefuse).not.toHaveBeenCalled();
    });
  });

  it("supports Arrow/Home/End navigation without leaking to map, isolates bidi text, preserves focus on reorder, and focuses heading if removed", async () => {
    const outerKey = vi.fn();
    const row1 = aboutRow("t-1", {
      title: "First\u202E<b>row</b>",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    const row2 = aboutRow("t-2", {
      title: "Second row",
      live: { state: "idle", needs: null, updatedAtMs: 3_000 },
    });

    aboutCall
      .mockResolvedValueOnce(aboutVm([row1, row2]))
      // Reorder: row2 moves ahead of row1!
      .mockResolvedValueOnce(
        aboutVm([
          { ...row2, live: { state: "needs_you", needs: "approval", updatedAtMs: 9_000 } },
          row1,
        ]),
      )
      // Remove row1!
      .mockResolvedValueOnce(aboutVm([row2]));

    const { rerender } = render(
      // biome-ignore lint/a11y/noStaticElementInteractions: verifies handled list keys stop before reaching outer map.
      <div onKeyDown={outerKey}>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          graphTick={1}
          focusHeadingToken={0}
          onOpenSavedNode={vi.fn()}
          onRefuse={vi.fn()}
        />
      </div>,
    );

    const list = await screen.findByRole("list", { name: "Conversations about this" });
    const buttons = within(list).getAllByRole("button");
    expect(buttons).toHaveLength(2);
    // Untrusted title is plain text inside isolated <bdi dir="auto">, never parsed as HTML.
    expect(list.querySelector("b")).toBeNull();
    const bdi = buttons[0].querySelector("bdi");
    expect(bdi).toHaveAttribute("dir", "auto");
    expect(bdi?.textContent).toBe("First\uFFFD<b>row</b>");

    // ArrowDown / ArrowUp / Home / End stay inside the list and stop propagation.
    buttons[0].focus();
    fireEvent.keyDown(buttons[0], { key: "ArrowDown" });
    expect(buttons[1]).toHaveFocus();
    fireEvent.keyDown(buttons[1], { key: "Home" });
    expect(buttons[0]).toHaveFocus();
    fireEvent.keyDown(buttons[0], { key: "End" });
    expect(buttons[1]).toHaveFocus();
    fireEvent.keyDown(buttons[1], { key: "ArrowUp" });
    expect(buttons[0]).toHaveFocus();
    expect(outerKey).not.toHaveBeenCalled();

    // Escape bubbles out to Inspector.
    fireEvent.keyDown(buttons[0], { key: "Escape" });
    expect(outerKey).toHaveBeenCalledTimes(1);

    // Reorder while row1 is focused -> focus follows row1 to index 1!
    vi.useFakeTimers();
    rerender(
      // biome-ignore lint/a11y/noStaticElementInteractions: verifies handled list keys stop before reaching outer map.
      <div onKeyDown={outerKey}>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          graphTick={2}
          focusHeadingToken={0}
          onOpenSavedNode={vi.fn()}
          onRefuse={vi.fn()}
        />
      </div>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    const reordered = within(
      screen.getByRole("list", { name: "Conversations about this" }),
    ).getAllByRole("button");
    expect(reordered[0]).toHaveTextContent("Second row");
    expect(reordered[1]).toHaveTextContent("First");
    // Focused row identity (`t-1`) is preserved automatically across the reorder!
    expect(reordered[1]).toHaveFocus();

    // Remove row1 -> focus falls back to the section heading.
    rerender(
      // biome-ignore lint/a11y/noStaticElementInteractions: verifies handled list keys stop before reaching outer map.
      <div onKeyDown={outerKey}>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          graphTick={3}
          focusHeadingToken={0}
          onOpenSavedNode={vi.fn()}
          onRefuse={vi.fn()}
        />
      </div>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(screen.getByTestId("node-conversations-heading")).toHaveFocus();

    // Background update while focus is OUTSIDE the section must NEVER steal focus!
    const outside = screen.getByRole("button", { name: "Outside control" });
    outside.focus();
    aboutCall.mockResolvedValueOnce(aboutVm([row2]));
    rerender(
      // biome-ignore lint/a11y/noStaticElementInteractions: verifies handled list keys stop before reaching outer map.
      <div onKeyDown={outerKey}>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          graphTick={4}
          focusHeadingToken={0}
          onOpenSavedNode={vi.fn()}
          onRefuse={vi.fn()}
        />
      </div>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(outside).toHaveFocus();

    // Explicit focusHeadingToken increment focuses the heading.
    rerender(
      // biome-ignore lint/a11y/noStaticElementInteractions: verifies handled list keys stop before reaching outer map.
      <div onKeyDown={outerKey}>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          graphTick={4}
          focusHeadingToken={1}
          onOpenSavedNode={vi.fn()}
          onRefuse={vi.fn()}
        />
      </div>,
    );
    expect(screen.getByTestId("node-conversations-heading")).toHaveFocus();
  });

  it("refreshes cleanly when a late valid local observation completes for the same connection generation", async () => {
    vi.useFakeTimers();
    let resolveNeighbours!: (vm: { nodes: []; pulls: []; partial: false }) => void;
    neighboursCall.mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveNeighbours = r;
        }),
    );
    aboutCall
      .mockResolvedValueOnce(aboutVm([]))
      .mockResolvedValueOnce(aboutVm([aboutRow("t-local", { title: "Observed after send" })]));

    function FullScreenObserverHost() {
      useFullScreenConversationObserver();
      return null;
    }

    primaryViewStore.setState({ view: COMPANION_VIEW });
    companionInsideStore.setState({
      main: true,
      vm: { state: "ready", place: "inside", threadId: "t-local", environmentId: "env-fixture" },
      opening: null,
    });
    const fullScreen = render(<FullScreenObserverHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // User leaves full screen back to River Inspector while `companion.neighbours` is still in flight.
    fullScreen.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });

    render(<NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText(ABOUT_EMPTY_TITLE)).toBeInTheDocument();

    // Now the late valid `companion.neighbours` completes for the SAME connection generation!
    await act(async () => {
      resolveNeighbours({ nodes: [], pulls: [], partial: false });
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    // Live listed title ("Live tide review") wins over raw title when matched in companionStore.
    expect(screen.getByText("Live tide review")).toBeInTheDocument();

    // Unused helper reference check keeps strict TS happy.
    expect(typeof fetchConversationNeighbours).toBe("function");
  });

  it("cancels both live and saved keyboard activations when blurred and refocused during cooldown or revalidation, or when focus leaves the section", async () => {
    vi.useFakeTimers();
    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    const openAboutRow = vi.fn(async () => true);
    const onBeforeOpen = vi.fn(async () => true);
    const onOpenSavedNode = vi.fn(async () => true);
    const onRefuse = vi.fn();

    aboutCall.mockResolvedValue(aboutVm([liveAndSaved]));

    render(
      <div>
        <button type="button">Outside control</button>
        <NodeConversations
          target={TARGET_A}
          onOpenSavedNode={onOpenSavedNode}
          onRefuse={onRefuse}
          onBeforeOpen={onBeforeOpen}
          openAboutRow={openAboutRow}
        />
      </div>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);

    // 1. Live keyboard activation: blur + refocus DURING 250 ms cooldown -> ZERO opens.
    const rowBtn = screen.getByRole("button", { name: /^Live tide review/ });
    rowBtn.focus();
    fireEvent.click(rowBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS - 100);
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS + ABOUT_COALESCE_MS);
    });
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onOpenSavedNode).not.toHaveBeenCalled();

    // 2. Saved keyboard activation: blur + refocus DURING 250 ms cooldown -> ZERO opens.
    // Force a fresh query timestamp right before pressing so cooldown is active.
    await act(async () => {
      window.dispatchEvent(new Event(DRIVES_CHANGED_EVENT));
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    const savedBtn = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS - 100);
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS + ABOUT_COALESCE_MS);
    });
    expect(onOpenSavedNode).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();

    // 3. Blur + refocus DURING revalidation query -> BOTH live and saved cancel with ZERO opens.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    let resolveLiveQuery!: (vm: AboutNodeVm) => void;
    aboutCall.mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveLiveQuery = r;
        }),
    );
    const liveBtn2 = screen.getByRole("button", { name: /^Live tide review/ });
    liveBtn2.focus();
    fireEvent.click(liveBtn2, { detail: 0 });
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
      resolveLiveQuery(aboutVm([liveAndSaved]));
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    let resolveSavedQuery!: (vm: AboutNodeVm) => void;
    aboutCall.mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveSavedQuery = r;
        }),
    );
    const savedBtn2 = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn2.focus();
    fireEvent.click(savedBtn2, { detail: 0 });
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
      resolveSavedQuery(aboutVm([liveAndSaved]));
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(onOpenSavedNode).not.toHaveBeenCalled();

    // 4. Focus moves outside section during revalidation query -> cancels keyboard activation.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    let resolveFocusLossQuery!: (vm: AboutNodeVm) => void;
    aboutCall.mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveFocusLossQuery = r;
        }),
    );
    const liveBtn3 = screen.getByRole("button", { name: /^Live tide review/ });
    liveBtn3.focus();
    fireEvent.click(liveBtn3, { detail: 0 });
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      screen.getByRole("button", { name: "Outside control" }).focus();
      resolveFocusLossQuery(aboutVm([liveAndSaved]));
      await Promise.resolve();
    });
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();
  });

  it("keeps focus safely, shows local fixed refusal without stale state, and logs allowlisted code when onOpenSavedNode returns false or throws", async () => {
    vi.useFakeTimers();
    const reportSpy = vi.spyOn(crashReport, "reportFrontendError");
    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    aboutCall.mockResolvedValue(aboutVm([liveAndSaved]));

    const captured: { isCurrent?: () => boolean } = {};
    const onOpenSavedNode = vi
      .fn()
      .mockImplementationOnce(async (_target, ctx) => {
        captured.isCurrent = ctx?.isCurrent;
        expect(captured.isCurrent?.()).toBe(true);
        return false;
      })
      .mockRejectedValueOnce(new Error("RAW_SECRET_PATH_CANARY_9911"));
    const onRefuse = vi.fn();

    const { rerender } = render(
      <NodeConversations target={TARGET_A} onOpenSavedNode={onOpenSavedNode} onRefuse={onRefuse} />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });

    const savedBtn = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("node-conversations-refusal")).toHaveTextContent(ABOUT_OPEN_REFUSAL);
    expect(savedBtn).toHaveFocus();
    expect(savedBtn).not.toHaveAttribute("aria-disabled");

    // Throw path: logs allowlisted code only (no raw canary), shows fixed refusal, keeps focus.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("node-conversations-refusal")).toHaveTextContent(
      ABOUT_VERIFY_REFUSAL,
    );
    expect(onRefuse).toHaveBeenCalledWith(ABOUT_VERIFY_REFUSAL);
    expect(savedBtn).toHaveFocus();
    const logged = reportSpy.mock.calls.map((c) => JSON.stringify(c)).join(" ");
    expect(logged).not.toContain("RAW_SECRET_PATH_CANARY_9911");

    // Captured AboutOpenContext.isCurrent() turns false as soon as the target changes.
    rerender(
      <NodeConversations target={TARGET_B} onOpenSavedNode={onOpenSavedNode} onRefuse={onRefuse} />,
    );
    expect(captured.isCurrent?.()).toBe(false);
  });

  it("cancels pending 300 ms busy retry immediately when hidden and revalidates cleanly on visibility return", async () => {
    vi.useFakeTimers();
    let visibility: DocumentVisibilityState = "visible";
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => visibility,
    });

    aboutCall
      .mockResolvedValueOnce(aboutVm([aboutRow("t-local", { title: "CANARY_BEFORE_HIDE" })]))
      .mockRejectedValueOnce({
        code: "REFUSED",
        reason: "neighbours_busy",
        message: "Busy",
        retryable: true,
      })
      .mockResolvedValueOnce(aboutVm([aboutRow("t-local", { title: "FRESH_AFTER_RETURN" })]));

    const { rerender } = render(
      <NodeConversations
        target={TARGET_A}
        graphTick={1}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText("Live tide review")).toBeInTheDocument();

    // Trigger invalidation -> hits busy -> arms 300 ms busy retry timer.
    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);

    // Hide document BEFORE 300 ms busy retry fires -> cancels timer, zero fetches while hidden!
    act(() => {
      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_BUSY_RETRY_MS * 5);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    expect(screen.queryByText("Live tide review")).toBeNull();

    // Return to visible -> immediate fresh read lands.
    companionStore.setState({
      active: {
        ...companionPage([
          companionThread("t-local", {
            title: "FRESH_AFTER_RETURN",
            project: GUIDE,
            state: "working",
            updatedAtMs: 8_000,
          }),
        ]),
        environmentId: "env-fixture",
        drivesRevision: 1,
      },
    });
    act(() => {
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(3);
    expect(screen.getByText("FRESH_AFTER_RETURN")).toBeInTheDocument();

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
  });

  it("synchronously masks stale live title canaries on equal-revision active.live=false, linked access off, aged linked row, and cleared local identity, refusing stale opens", async () => {
    vi.useFakeTimers();
    const birch = companionMachine("env-birch", { label: "Birch" });
    const freshLinked = linkedThread(birch, "t-linked", {
      title: "LINKED_LIVE_CANARY",
      project: { ...GUIDE, key: "env-birch/p-guide" },
      state: "working",
      updatedAtMs: 9_000,
    });
    const localRow = companionThread("t-local", {
      title: "LOCAL_LIVE_CANARY",
      project: GUIDE,
      state: "working",
      updatedAtMs: 5_000,
    });

    companionStore.setState({
      on: true,
      status: companionStatus(null),
      active: {
        ...companionPage([localRow, freshLinked], { revision: 1 }),
        environmentId: "env-fixture",
        drivesRevision: 1,
        others: { access: "on", sentence: null },
      },
    });

    const savedLinkedAbout = aboutRow("t-linked", {
      environmentId: "env-birch",
      title: "Saved Birch title",
      live: null,
      savedNodeId: "n-saved-birch",
    });
    const localAbout = aboutRow("t-local", {
      title: "LOCAL_LIVE_CANARY",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });

    const openAboutRow = vi.fn(async () => true);
    const onRefuse = vi.fn();
    aboutCall.mockResolvedValue(aboutVm([localAbout, savedLinkedAbout]));

    render(
      <NodeConversations
        target={TARGET_A}
        onOpenSavedNode={vi.fn()}
        onRefuse={onRefuse}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText("LOCAL_LIVE_CANARY")).toBeInTheDocument();
    expect(screen.getByText("LINKED_LIVE_CANARY")).toBeInTheDocument();
    expect(screen.getByText("This device")).toBeInTheDocument();

    // active.live flips false WITHOUT a revision bump -> synchronous immediate masking!
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({ active: { ...prev, live: false } });
    });
    expect(screen.queryByText("LOCAL_LIVE_CANARY")).toBeNull();
    expect(screen.queryByText("LINKED_LIVE_CANARY")).toBeNull();
    expect(screen.getByText("Checking linked conversations…")).toBeInTheDocument();

    // Restore live listing and settle again.
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({ active: { ...prev, live: true } });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(screen.getByText("LINKED_LIVE_CANARY")).toBeInTheDocument();

    // Revoke linked access (others.access off) WITHOUT revision bump -> immediate masking!
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({
        active: { ...prev, others: { access: "off", sentence: "Hidden." } },
      });
    });
    expect(screen.queryByText("LINKED_LIVE_CANARY")).toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(screen.queryByText("LINKED_LIVE_CANARY")).toBeNull();
    expect(screen.getByText("Saved Birch title")).toBeInTheDocument();

    // Restore linked access and settle again.
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({
        active: { ...prev, others: { access: "on", sentence: null } },
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(screen.getByText("LINKED_LIVE_CANARY")).toBeInTheDocument();

    // Age linked row (oldMs: 5000) WITHOUT revision bump -> immediate masking & refused open!
    const agedLinked = {
      ...freshLinked,
      machine: { ...freshLinked.machine, oldMs: 5_000 },
    };
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({ active: { ...prev, rows: [localRow, agedLinked] } });
    });
    expect(screen.queryByText("LINKED_LIVE_CANARY")).toBeNull();
    expect(
      canOpenVerifiedLiveRow(
        {
          environmentId: "env-birch",
          projectId: "p-guide",
          threadId: "t-linked",
          isLinked: true,
        },
        companionStore.getState(),
        "env-fixture",
      ),
    ).toBe(false);

    // Clear local identity (`companionLocalEnvironment() -> null`) without revision bump!
    // Remove `environmentId` and use a project key with no env prefix so localEnvironment() === null.
    const unenvLocalRow = companionThread("t-local", {
      title: "LOCAL_LIVE_CANARY",
      project: { ...GUIDE, key: "p-guide" },
      state: "working",
      updatedAtMs: 5_000,
    });
    aboutCall.mockResolvedValue(aboutVm([localAbout]));
    act(() => {
      const prev = companionStore.getState().active;
      if (prev === null) throw new Error("expected active");
      companionStore.setState({
        active: { ...prev, environmentId: undefined, rows: [unenvLocalRow] },
      });
    });
    expect(screen.queryByText("This device")).toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS + ABOUT_COOLDOWN_MS);
    });
    // Rendered daemon row must NEVER be labeled "This device", and clicking it refuses open!
    expect(screen.queryByText("This device")).toBeNull();
    const unprovenBtn = screen.getByRole("button", { name: /^LOCAL_LIVE_CANARY/ });
    fireEvent.click(unprovenBtn, { detail: 1 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onRefuse).toHaveBeenCalledWith(ABOUT_STALE_REFUSAL);
  });

  it("never renders mixed live title canary while disconnected or unknown status, and triggers independent saved-only read", async () => {
    vi.useFakeTimers();

    // Subcase A: Disconnected (`not_running`) receives mixed daemon response first, then saved-only.
    companionStore.setState({
      on: true,
      status: companionStatus("not_running"),
    });
    aboutCall
      .mockResolvedValueOnce(
        aboutVm([
          aboutRow("t-saved", {
            title: "MIXED_LIVE_CANARY_OFFLINE",
            savedNodeId: "n-saved-1",
            live: { state: "working", needs: null, updatedAtMs: 5_000 },
          }),
        ]),
      )
      .mockResolvedValueOnce(
        aboutVm([
          aboutRow("t-saved", {
            title: "Genuine saved title",
            savedNodeId: "n-saved-1",
            live: null,
          }),
        ]),
      );

    const { rerender } = render(
      <NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("MIXED_LIVE_CANARY_OFFLINE")).toBeNull();
    expect(screen.getByText("Checking linked conversations…")).toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    expect(screen.queryByText("MIXED_LIVE_CANARY_OFFLINE")).toBeNull();
    expect(screen.getByText("Genuine saved title")).toBeInTheDocument();
    expect(screen.getByText(ABOUT_DISCONNECTED_NOTE)).toBeInTheDocument();

    // Subcase B: Unknown status (`status: null`) receives mixed daemon response -> NEVER leaks canary!
    companionStore.setState({ on: true, status: null });
    aboutCall
      .mockResolvedValueOnce(
        aboutVm([
          aboutRow("t-saved-2", {
            title: "MIXED_LIVE_CANARY_UNKNOWN",
            savedNodeId: "n-saved-2",
            live: { state: "working", needs: null, updatedAtMs: 9_000 },
          }),
        ]),
      )
      .mockResolvedValueOnce(
        aboutVm([
          aboutRow("t-saved-2", {
            title: "Saved title after unknown",
            savedNodeId: "n-saved-2",
            live: null,
          }),
        ]),
      );

    rerender(<NodeConversations target={TARGET_B} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.queryByText("MIXED_LIVE_CANARY_UNKNOWN")).toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(screen.queryByText("MIXED_LIVE_CANARY_UNKNOWN")).toBeNull();
    expect(screen.getByText("Saved title after unknown")).toBeInTheDocument();
  });

  it("completed-A -> B -> pending-A never re-shows stale completed-A, and rejects unreconciled older revisions", async () => {
    vi.useFakeTimers();
    let resolveB!: (vm: AboutNodeVm) => void;
    let resolveSecondA!: (vm: AboutNodeVm) => void;
    aboutCall
      .mockResolvedValueOnce(aboutVm([aboutRow("t-a1", { title: "COMPLETED_A_STALE_CANARY" })]))
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveB = r;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveSecondA = r;
          }),
      );

    const { rerender } = render(
      <NodeConversations
        target={TARGET_A}
        graphTick={1}
        drivesRevision={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    // Wait: drivesRevision prop is 2 while aboutVm defaulted drivesRevision to 1 -> test reconciliation first!
    // Re-mock cleanly with matching drivesRevision = 2 for the completed-A -> B -> pending-A check.
    expect(screen.queryByText("COMPLETED_A_STALE_CANARY")).toBeNull();

    aboutCall.mockReset();
    aboutCall
      .mockResolvedValueOnce(
        aboutVm([aboutRow("t-a1", { title: "COMPLETED_A_STALE_CANARY" })], false, 1, 2),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveB = r;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveSecondA = r;
          }),
      );

    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={2}
        drivesRevision={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(screen.getByText("COMPLETED_A_STALE_CANARY")).toBeInTheDocument();

    // Switch to B (pending) -> completed-A masked immediately.
    rerender(
      <NodeConversations
        target={TARGET_B}
        graphTick={2}
        drivesRevision={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    expect(screen.queryByText("COMPLETED_A_STALE_CANARY")).toBeNull();

    // Switch BACK to A while second A is still pending -> completed-A MUST NEVER reappear!
    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={2}
        drivesRevision={2}
        onOpenSavedNode={vi.fn()}
        onRefuse={vi.fn()}
      />,
    );
    expect(screen.queryByText("COMPLETED_A_STALE_CANARY")).toBeNull();
    expect(screen.getByText("Checking linked conversations…")).toBeInTheDocument();

    // Late B completion is dropped; second A completion renders cleanly.
    await act(async () => {
      resolveB(aboutVm([aboutRow("t-b1", { title: "STALE_B_ROW" })], false, 1, 2));
      await Promise.resolve();
    });
    expect(screen.queryByText("STALE_B_ROW")).toBeNull();
    expect(screen.queryByText("COMPLETED_A_STALE_CANARY")).toBeNull();

    await act(async () => {
      resolveSecondA(aboutVm([aboutRow("t-a2", { title: "SECOND_A_FRESH" })], false, 1, 2));
      await Promise.resolve();
    });
    expect(screen.getByText("SECOND_A_FRESH")).toBeInTheDocument();
  });

  it("renders a current answer cleanly under React StrictMode effect replay with stable stores and props", async () => {
    vi.useFakeTimers();
    let resolveFirst!: (vm: AboutNodeVm) => void;
    let resolveReplay!: (vm: AboutNodeVm) => void;
    aboutCall
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveFirst = r;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveReplay = r;
          }),
      );

    render(
      <StrictMode>
        <NodeConversations target={TARGET_A} onOpenSavedNode={vi.fn()} onRefuse={vi.fn()} />
      </StrictMode>,
    );

    // Mount #1 fired immediately; StrictMode cleanup cancelled it and replay armed coalescing.
    expect(aboutCall).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Checking linked conversations…")).toBeInTheDocument();

    // Settle the cancelled first request -> ignored without stranding the replayed read.
    await act(async () => {
      resolveFirst(aboutVm([aboutRow("t-cancelled", { title: "CANCELLED_MOUNT_ONE" })]));
      await Promise.resolve();
    });
    expect(screen.queryByText("CANCELLED_MOUNT_ONE")).toBeNull();

    // Advance coalescing with completely stable stores and props -> replay read fires and renders!
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    await act(async () => {
      resolveReplay(aboutVm([aboutRow("t-local", { title: "StrictMode settled row" })]));
      await Promise.resolve();
    });
    expect(screen.getByText("Live tide review")).toBeInTheDocument();
    expect(screen.queryByText("Checking linked conversations…")).toBeNull();
  });

  it("captures press-time activation token, keeps focus/blur/duplicate guards alive through pending handoffs, and allows only modal focus transfer", async () => {
    vi.useFakeTimers();
    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    aboutCall.mockResolvedValue(aboutVm([liveAndSaved]));

    let nextActionId = 100;
    const onBeginActivation = vi.fn(() => ({
      actionId: ++nextActionId,
      visitTicket: 7,
      authorityGen: 3,
    }));
    const onRefuse = vi.fn();

    let savedCtx: AboutOpenContext | undefined;
    let resolveSaved!: (opened: boolean) => void;
    const onOpenSavedNode = vi.fn(
      (_target: unknown, ctx?: AboutOpenContext) =>
        new Promise<boolean>((resolve) => {
          savedCtx = ctx;
          resolveSaved = resolve;
        }),
    );

    let liveOpenIsCurrent: (() => boolean) | undefined;
    let resolveLiveOpen!: (opened: boolean) => void;
    const openAboutRow = vi.fn(
      (_target: unknown, opts?: { actionId?: number; isCurrent?: () => boolean }) =>
        new Promise<boolean>((resolve) => {
          liveOpenIsCurrent = opts?.isCurrent;
          resolveLiveOpen = resolve;
        }),
    );
    const onBeforeOpen = vi.fn(async () => true);

    render(
      <div>
        <button type="button">Outside control</button>
        <div role="dialog" aria-label="Leave confirmation">
          <button type="button">Leave file</button>
        </div>
        <NodeConversations
          target={TARGET_A}
          onBeginActivation={onBeginActivation}
          onOpenSavedNode={onOpenSavedNode}
          onRefuse={onRefuse}
          onBeforeOpen={onBeforeOpen}
          openAboutRow={openAboutRow}
        />
      </div>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });

    const outsideBtn = screen.getByRole("button", { name: "Outside control" });
    const modalBtn = screen.getByRole("button", { name: "Leave file" });

    // 1. Tab away during pending `onOpenSavedNode`: isCurrent() flips false while duplicate press is suppressed.
    const savedBtn = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    expect(onBeginActivation).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onOpenSavedNode).toHaveBeenCalledTimes(1);
    expect(savedCtx?.actionId).toBe(101);
    expect(savedCtx?.activation).toEqual({ actionId: 101, visitTicket: 7, authorityGen: 3 });
    expect(savedCtx?.isCurrent()).toBe(true);
    expect(savedBtn).toHaveAttribute("aria-disabled", "true");

    // Duplicate click while `onOpenSavedNode` is still pending is suppressed (zero extra calls).
    const callsBeforeDup = aboutCall.mock.calls.length;
    fireEvent.click(savedBtn, { detail: 0 });
    expect(aboutCall).toHaveBeenCalledTimes(callsBeforeDup);
    expect(onOpenSavedNode).toHaveBeenCalledTimes(1);

    // Tab outside section while `onOpenSavedNode` is pending -> cancels immediately!
    act(() => {
      outsideBtn.focus();
    });
    expect(savedCtx?.isCurrent()).toBe(false);
    await act(async () => {
      resolveSaved(false);
      await Promise.resolve();
    });
    expect(savedBtn).not.toHaveAttribute("aria-disabled");
    expect(outsideBtn).toHaveFocus();

    // 2. Modal focus transfer during pending `onOpenSavedNode`: allowed while `onModalFocus(true)`,
    //    re-armed after `onModalFocus(false)`, and window blur still cancels cleanly.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onOpenSavedNode).toHaveBeenCalledTimes(2);
    expect(savedCtx?.actionId).toBe(102);
    expect(savedCtx?.isCurrent()).toBe(true);

    act(() => {
      savedCtx?.onModalFocus?.(true);
      modalBtn.focus();
    });
    expect(savedCtx?.isCurrent()).toBe(true);
    expect(savedBtn).toHaveAttribute("aria-disabled", "true");

    // Window blur while modal is pending still cancels cleanly!
    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(savedCtx?.isCurrent()).toBe(false);
    await act(async () => {
      savedCtx?.onModalFocus?.(false);
      resolveSaved(false);
      await Promise.resolve();
    });
    expect(savedBtn).not.toHaveAttribute("aria-disabled");

    // 3. Re-arming after `onModalFocus(false)` cancels subsequent Tab away before approval settles.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => {
      savedCtx?.onModalFocus?.(true);
      modalBtn.focus();
    });
    expect(savedCtx?.isCurrent()).toBe(true);
    act(() => {
      savedBtn.focus();
      savedCtx?.onModalFocus?.(false);
    });
    expect(savedCtx?.isCurrent()).toBe(true);
    act(() => {
      outsideBtn.focus();
    });
    expect(savedCtx?.isCurrent()).toBe(false);
    await act(async () => {
      resolveSaved(false);
      await Promise.resolve();
    });

    // 4. Tab away during pending `openAboutRow` flips `options.isCurrent()` false and keeps suppression until settle.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    const rowBtn = screen.getByRole("button", { name: /^Live tide review/ });
    rowBtn.focus();
    fireEvent.click(rowBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(openAboutRow).toHaveBeenCalledWith(
      { environmentId: "env-fixture", threadId: "t-local" },
      expect.objectContaining({ actionId: 104, isCurrent: expect.any(Function) }),
    );
    expect(liveOpenIsCurrent?.()).toBe(true);
    expect(rowBtn).toHaveAttribute("aria-disabled", "true");

    act(() => {
      outsideBtn.focus();
    });
    expect(liveOpenIsCurrent?.()).toBe(false);
    await act(async () => {
      resolveLiveOpen(false);
      await Promise.resolve();
    });
    expect(rowBtn).not.toHaveAttribute("aria-disabled");

    // 5. Focus remains recoverable: a fresh press after previous cancellation settles cleanly.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    savedBtn.focus();
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(savedCtx?.isCurrent()).toBe(true);
    await act(async () => {
      resolveSaved(true);
      await Promise.resolve();
    });
    expect(savedBtn).not.toHaveAttribute("aria-disabled");

    // 6. The question goes and the map gives the focus to its stone, before or after the section is
    //    told: nobody moved on. The person's own next step still cancels.
    for (const order of ["focus first", "told first"] as const) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
      });
      savedBtn.focus();
      fireEvent.click(savedBtn, { detail: 0 });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      act(() => {
        savedCtx?.onModalFocus?.(true);
        modalBtn.focus();
      });
      act(() => {
        if (order === "told first") savedCtx?.onModalFocus?.(false);
        giveFocusBack(() => outsideBtn.focus());
        if (order === "focus first") savedCtx?.onModalFocus?.(false);
      });
      expect(outsideBtn).toHaveFocus();
      expect(savedCtx?.isCurrent(), order).toBe(true);
      act(() => modalBtn.focus());
      expect(savedCtx?.isCurrent(), order).toBe(false);
      await act(async () => {
        resolveSaved(false);
        await Promise.resolve();
      });
    }
  });

  it("never unlocks a newer same-row activation when an older deferred opener settles across a graph refresh", async () => {
    vi.useFakeTimers();
    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    aboutCall.mockResolvedValue(aboutVm([liveAndSaved]));

    let nextActionId = 200;
    const onBeginActivation = vi.fn(() => ({
      actionId: ++nextActionId,
      visitTicket: 9,
      authorityGen: 4,
    }));
    const onBeforeOpen = vi.fn(async () => true);
    const onRefuse = vi.fn();

    const liveResolvers: Array<(opened: boolean) => void> = [];
    const openAboutRow = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          liveResolvers.push(resolve);
        }),
    );

    const savedResolvers: Array<(opened: boolean) => void> = [];
    const onOpenSavedNode = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          savedResolvers.push(resolve);
        }),
    );

    const { rerender } = render(
      <NodeConversations
        target={TARGET_A}
        graphTick={1}
        onBeginActivation={onBeginActivation}
        onOpenSavedNode={onOpenSavedNode}
        onRefuse={onRefuse}
        onBeforeOpen={onBeforeOpen}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });

    // 1. Live row: start opener #1 (deferred).
    const rowBtn1 = screen.getByRole("button", { name: /^Live tide review/ });
    rowBtn1.focus();
    fireEvent.click(rowBtn1, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(openAboutRow).toHaveBeenCalledTimes(1);
    expect(liveResolvers).toHaveLength(1);
    expect(rowBtn1).toHaveAttribute("aria-disabled", "true");
    expect(rowBtn1).toHaveAttribute("aria-busy", "true");

    // Refresh graph -> same row returns while opener #1 is STILL pending.
    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={2}
        onBeginActivation={onBeginActivation}
        onOpenSavedNode={onOpenSavedNode}
        onRefuse={onRefuse}
        onBeforeOpen={onBeforeOpen}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS + ABOUT_COOLDOWN_MS);
    });

    // Start opener #2 on the EXACT same row and destination (deferred).
    const rowBtn2 = screen.getByRole("button", { name: /^Live tide review/ });
    rowBtn2.focus();
    fireEvent.click(rowBtn2, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(openAboutRow).toHaveBeenCalledTimes(2);
    expect(liveResolvers).toHaveLength(2);
    expect(rowBtn2).toHaveAttribute("aria-disabled", "true");
    expect(rowBtn2).toHaveAttribute("aria-busy", "true");

    // Settle the OLDER opener (#1) while opener #2 is still pending -> MUST NOT unlock!
    await act(async () => {
      liveResolvers[0]?.(false);
      await Promise.resolve();
    });
    expect(rowBtn2).toHaveAttribute("aria-disabled", "true");
    expect(rowBtn2).toHaveAttribute("aria-busy", "true");

    // A third press while opener #2 is still pending MUST NOT start!
    const beginCallsBeforeThird = onBeginActivation.mock.calls.length;
    const aboutCallsBeforeThird = aboutCall.mock.calls.length;
    const beforeOpenCallsBeforeThird = onBeforeOpen.mock.calls.length;
    fireEvent.click(rowBtn2, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(onBeginActivation).toHaveBeenCalledTimes(beginCallsBeforeThird);
    expect(aboutCall).toHaveBeenCalledTimes(aboutCallsBeforeThird);
    expect(onBeforeOpen).toHaveBeenCalledTimes(beforeOpenCallsBeforeThird);
    expect(openAboutRow).toHaveBeenCalledTimes(2);

    // Once opener #2 settles, busy clears cleanly and a fresh press can proceed!
    await act(async () => {
      liveResolvers[1]?.(true);
      await Promise.resolve();
    });
    expect(rowBtn2).not.toHaveAttribute("aria-disabled");
    expect(rowBtn2).not.toHaveAttribute("aria-busy");

    // 2. Saved copy button: same cross-refresh late-cleanup protection for `onOpenSavedNode`.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    const savedBtn1 = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn1.focus();
    fireEvent.click(savedBtn1, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onOpenSavedNode).toHaveBeenCalledTimes(1);

    rerender(
      <NodeConversations
        target={TARGET_A}
        graphTick={3}
        onBeginActivation={onBeginActivation}
        onOpenSavedNode={onOpenSavedNode}
        onRefuse={onRefuse}
        onBeforeOpen={onBeforeOpen}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COALESCE_MS + ABOUT_COOLDOWN_MS);
    });

    const savedBtn2 = screen.getByRole("button", { name: /Open saved copy/ });
    savedBtn2.focus();
    fireEvent.click(savedBtn2, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onOpenSavedNode).toHaveBeenCalledTimes(2);
    expect(savedBtn2).toHaveAttribute("aria-disabled", "true");
    expect(savedBtn2).toHaveAttribute("aria-busy", "true");

    // Settle older saved opener #1 -> MUST NOT unlock saved opener #2!
    await act(async () => {
      savedResolvers[0]?.(false);
      await Promise.resolve();
    });
    expect(savedBtn2).toHaveAttribute("aria-disabled", "true");
    expect(savedBtn2).toHaveAttribute("aria-busy", "true");

    const aboutCallsBeforeThirdSaved = aboutCall.mock.calls.length;
    fireEvent.click(savedBtn2, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(aboutCallsBeforeThirdSaved);
    expect(onOpenSavedNode).toHaveBeenCalledTimes(2);

    // Settling saved opener #2 unlocks cleanly.
    await act(async () => {
      savedResolvers[1]?.(true);
      await Promise.resolve();
    });
    expect(savedBtn2).not.toHaveAttribute("aria-disabled");
    expect(savedBtn2).not.toHaveAttribute("aria-busy");
  });

  it("treats null from a supplied onBeginActivation as immediate refusal with zero revalidation or opener calls", async () => {
    vi.useFakeTimers();
    const liveAndSaved = aboutRow("t-local", {
      title: "Live tide review",
      relation: "about",
      savedNodeId: "n-saved-chat",
      live: { state: "working", needs: null, updatedAtMs: 5_000 },
    });
    aboutCall.mockResolvedValue(aboutVm([liveAndSaved]));

    const onBeginActivation = vi.fn(() => null);
    const onBeforeOpen = vi.fn(async () => true);
    const openAboutRow = vi.fn(async () => true);
    const onOpenSavedNode = vi.fn(async () => true);
    const onRefuse = vi.fn();

    render(
      <NodeConversations
        target={TARGET_A}
        onBeginActivation={onBeginActivation}
        onOpenSavedNode={onOpenSavedNode}
        onRefuse={onRefuse}
        onBeforeOpen={onBeforeOpen}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(aboutCall).toHaveBeenCalledTimes(1);

    const rowBtn = screen.getByRole("button", { name: /^Live tide review/ });
    const savedBtn = screen.getByRole("button", { name: /Open saved copy/ });

    // Press live row when capture returns null -> immediate refusal, zero opener/revalidation calls.
    fireEvent.click(rowBtn, { detail: 1 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(onBeginActivation).toHaveBeenCalledTimes(1);
    expect(aboutCall).toHaveBeenCalledTimes(1);
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onOpenSavedNode).not.toHaveBeenCalled();
    expect(onRefuse).toHaveBeenCalledWith(ABOUT_OPEN_REFUSAL);
    expect(screen.getByTestId("node-conversations-refusal")).toHaveTextContent(ABOUT_OPEN_REFUSAL);
    expect(rowBtn).not.toHaveAttribute("aria-disabled");

    // Press saved-copy button when capture returns null -> immediate refusal, zero opener/revalidation calls.
    fireEvent.click(savedBtn, { detail: 0 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    expect(onBeginActivation).toHaveBeenCalledTimes(2);
    expect(aboutCall).toHaveBeenCalledTimes(1);
    expect(onBeforeOpen).not.toHaveBeenCalled();
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onOpenSavedNode).not.toHaveBeenCalled();
    expect(onRefuse).toHaveBeenCalledTimes(2);
    expect(savedBtn).not.toHaveAttribute("aria-disabled");
  });
});
