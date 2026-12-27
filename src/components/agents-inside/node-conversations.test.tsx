/**
 * Lazy desktop Inspector section "Conversations about this" (story 3.4, A3-REQ-06):
 * empty/partial/disconnected/off states, sorting & project-validated merging, fresh local & linked
 * enrichment without stale label copying, bidi isolation, synchronous masking on invalidation,
 * A->B->A race dropping, single 300 ms busy retry, 250 ms cooldown wait & press revalidation,
 * keyboard navigation & focus preservation, local observation refresh, and allowlisted logging.
 */
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import * as crashReport from "@/lib/crash-report";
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
  prepareAboutRows,
  readAboutCompanionSnapshot,
} from "@/lib/places/node-about";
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
  ABOUT_PARTIAL_NOTE,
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

  it("drops live-only rows when offline and never infers This device from a null local environment", () => {
    companionStore.setState({
      on: true,
      status: companionStatus("not_running"),
    });
    const snap = readAboutCompanionSnapshot(companionStore.getState(), null);
    const out = prepareAboutRows(
      [
        aboutRow("t-live-only", { live: { state: "working", needs: null, updatedAtMs: 5_000 } }),
        aboutRow("t-saved", {
          title: "Kept chat",
          savedNodeId: "n-kept",
          live: { state: "working", needs: null, updatedAtMs: 5_000 },
        }),
      ],
      false,
      snap,
    );
    expect(out.rows).toHaveLength(1);
    expect(out.rows[0]).toMatchObject({
      threadId: "t-saved",
      live: null,
      savedNodeId: "n-kept",
      machineLabel: null,
    });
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
    const onOpenSavedNode = vi.fn(async () => {});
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
    expect(onBeforeOpen).toHaveBeenCalledWith({ keyboard: false });
    expect(openAboutRow).toHaveBeenCalledWith({
      environmentId: "env-fixture",
      threadId: "t-local",
    });
    expect(onOpenSavedNode).not.toHaveBeenCalled();

    // Now click the separate "Open saved copy" button after cooldown.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    const savedCopyBtn = screen.getByRole("button", { name: /Open saved copy/ });
    fireEvent.click(savedCopyBtn);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(aboutCall).toHaveBeenCalledTimes(5);
    expect(onOpenSavedNode).toHaveBeenCalledWith({
      server: TARGET_A.server,
      domain: TARGET_A.domain,
      nodeId: "n-saved-chat",
    });
  });

  it("never auto-retries an open when revalidation returns busy, and refuses without navigating", async () => {
    vi.useFakeTimers();
    const openAboutRow = vi.fn(async () => true);
    const onRefuse = vi.fn();
    aboutCall
      .mockResolvedValueOnce(aboutVm([aboutRow("t-1", { title: "One" })]))
      .mockRejectedValueOnce({
        code: "REFUSED",
        reason: "neighbours_busy",
        message: "Busy",
        retryable: true,
      });

    render(
      <NodeConversations
        target={TARGET_A}
        onOpenSavedNode={vi.fn()}
        onRefuse={onRefuse}
        openAboutRow={openAboutRow}
      />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_COOLDOWN_MS);
    });
    fireEvent.click(screen.getByRole("button", { name: /One/ }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ABOUT_BUSY_RETRY_MS * 3);
    });
    expect(aboutCall).toHaveBeenCalledTimes(2);
    expect(openAboutRow).not.toHaveBeenCalled();
    expect(onRefuse).toHaveBeenCalledWith(ABOUT_VERIFY_REFUSAL);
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
});
