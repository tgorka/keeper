/**
 * The River view against a fake `CoreClient` (journey E02 S2): the plan's I/O matrix — open, travel,
 * page size, rows, pager, edges, keyboard, marks, error, stale frame — and axe (E02-REQ-44). The fake answers `app.domains`, `graph.river` (the fixture drive of
 * `dev/river-fixture.ts`), `graph.view_node` and `graph.watch`; nothing else reaches the view
 * (INV-18). Journey E02 S4: New window (`Ctrl Enter`, the button), the leaf viewer and the map kept
 * after it closes, a detached window's start focus, and a journey link opened in keeper's window —
 * the shell's commands stubbed at the IPC client.
 */
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import * as subjectModule from "@/components/companion-chat/subject";
import {
  desktopJourneyShell,
  detachedJourneyShell,
  phoneJourneyShell,
  setSubjectLoaderForTest,
  tabletJourneyShell,
} from "@/lib/contributions/journey-shell";
import {
  type CoreClient,
  type CoreError,
  type CoreWatchHandlers,
  coreClient,
  resetCoreClientForTest,
} from "@/lib/core";
import type {
  DomainVm,
  GraphFindInput,
  GraphRiverInput,
  GraphRiverOutput,
  GraphWatchOutput,
  ViewNode,
} from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText, journeyOpenWindow } from "@/lib/ipc/client";
import { openedLinkStore } from "@/lib/links/open-link";
import { openProposedTexts } from "@/lib/open-setting";
import { conversationVm, neighboursOf } from "@/lib/places/conversation";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { keepQuiet } from "@/lib/quiet";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore } from "@/lib/stores/companion";
import { afterKeysReleased, followKeys } from "@/lib/stores/companion-inside";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  askedTextsStore,
  proposedTextsStoneStore,
  resetProposedTextsStoneForTest,
} from "@/lib/stores/proposed-texts";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { overviewFixture } from "@/test/drives-sync-fixture";
import {
  findNodes,
  HOME_DOMAIN,
  HOME_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
  TEAM_IDS,
} from "../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";
import { ASK_NOT_OPENED, ASK_TIMED_OUT, ASKS_WITHIN_MS, askAbout } from "./ask-about";
import { resetAskAboutForTest } from "./ask-gate";
import { resetAskHandoffForTest } from "./ask-handoff";
import type { LeafViewerProps } from "./leaf-viewer";
import * as frameStoreMod from "./open-file/frame-store";
import type { PlaceVm } from "./places/contract";
import {
  ASK_HANDOFF,
  FACE_FILTER,
  FEATURE_STONE,
  OPEN_FILE,
  RELATION_NOTE,
  RIVER_MENU,
} from "./pressed";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import type { JourneyShell } from "./shell-port";

beforeAll(async () => {
  await Promise.all([FACE_FILTER.load(), ASK_HANDOFF.load()]);
});

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  journeyOpenWindow: vi.fn(),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

interface Fake {
  rivers: GraphRiverInput[];
  watches: CoreWatchHandlers<GraphWatchOutput>[];
  fail: CoreError | null;
  frame: (input: GraphRiverInput) => GraphRiverOutput;
  /** How many times `app.domains` was asked. */
  domainAsks: number;
  /** While set, `app.domains` fails with it. */
  domainsFail: CoreError | null;
  /** While set, `app.domains` waits for it. */
  domainsGate: Promise<void> | null;
  /** While set, `graph.river` waits for it after recording its input. */
  riverGate: Promise<void> | null;
  /** While set, a watch's start is refused (the graph not here). */
  watchRefused: boolean;
}

function fakeClient(domains: DomainVm[] = [RIVER_DOMAIN]): Fake {
  const fake: Fake = {
    rivers: [],
    watches: [],
    fail: null,
    frame: riverFrame,
    domainAsks: 0,
    domainsFail: null,
    domainsGate: null,
    riverGate: null,
    watchRefused: false,
  };
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "app.domains") {
        fake.domainAsks += 1;
        if (fake.domainsGate !== null) await fake.domainsGate;
        if (fake.domainsFail !== null) throw fake.domainsFail;
        return { domains };
      }
      if (operation === "graph.find") return findNodes(input as GraphFindInput);
      if (operation === "link.resolve") {
        const { link } = input as { link: string };
        const [, domain, node] = /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec(link) ?? [];
        return { kind: "node", server: RIVER_DOMAIN.server, domain, node };
      }
      if (operation === "graph.view_node") {
        return riverViewNode(input as ViewNode);
      }
      if (operation === "graph.river") {
        fake.rivers.push(input as GraphRiverInput);
        if (fake.riverGate !== null) await fake.riverGate;
        if (fake.fail !== null) throw fake.fail;
        return fake.frame(input as GraphRiverInput);
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch(_operation: string, _input: unknown, handlers: CoreWatchHandlers<GraphWatchOutput>) {
      fake.watches.push(handlers);
      const started = fake.watchRefused
        ? Promise.reject({
            code: "NOT_FOUND",
            reason: "unknown_domain",
            message: "no",
            retryable: false,
          })
        : Promise.resolve();
      return { started, stop() {} };
    },
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
  return fake;
}

const last = <T,>(list: readonly T[]): T | undefined => list[list.length - 1];
const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
const places = (place: string) => [
  ...document.querySelectorAll<HTMLElement>(`[data-place="${place}"]`),
];
const landscape = () =>
  document.querySelector<HTMLElement>(".journey-backdrop")?.dataset.landscape ?? null;
const breadcrumb = () => screen.getByRole("navigation", { name: "Breadcrumb" });
const crumbs = () =>
  within(breadcrumb())
    .getAllByRole("listitem")
    .map((li) => li.textContent);

/** A promise and the function that settles it. */
function gate(): { promise: Promise<void>; open(): void } {
  let open = () => {};
  const promise = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { promise, open };
}

const STORAGE_FAILED: CoreError = {
  code: "UNAVAILABLE",
  reason: "storage_unavailable",
  message: "The drive's replica could not be read.",
  retryable: true,
};

async function opened(fake: Fake, shell: JourneyShell | null = desktopJourneyShell) {
  render(<RiverView shell={shell ?? undefined} />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  return fake;
}

async function travel(id: string) {
  fireEvent.click(await waitFor(() => button(id)));
  await waitFor(() => expect(stoneOf(id)?.dataset.place).toBe("river"));
  if (id === RIVER_IDS.y2026) await screen.findByRole("list", { name: "2026 entries" });
}

/** Moderate, serious and critical axe violations in `root`. */
async function axeSerious(root: Element) {
  const result = await axe.run(root, { resultTypes: ["violations"] });
  return result.violations
    .filter((v) => v.impact === "moderate" || v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

beforeEach(() => {
  // A test build records the step marks (E02-REQ-21).
  window.__KEEPER_JOURNEY_MARKS__ = true;
  performance.clearMarks();
});

afterEach(() => {
  window.__KEEPER_JOURNEY_MARKS__ = undefined;
  resetAskAboutForTest();
  resetAskHandoffForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
  openedLinkStore.setState({ latest: null, count: 0, held: null });
  resetFollowedLinksForTest();
});

describe("open (E02-REQ-09, E02-REQ-16)", () => {
  it("puts the drive root in the river with its flag, no parent, four children on the right", async () => {
    const fake = await opened(fakeClient());
    const root = stoneOf(RIVER_IDS.root);
    expect(root?.dataset.place).toBe("river");
    expect(within(root as HTMLElement).getByText("Drive root")).toBeInTheDocument();
    expect(root?.querySelector(".journey-flag")).not.toBeNull();
    expect(places("parent")).toHaveLength(0);
    expect(places("right").map((el) => el.textContent)).toEqual([
      expect.stringContaining("Notes"),
      expect.stringContaining("Session records"),
      expect.stringContaining("Inbox"),
      expect.stringContaining("Agents"),
    ]);
    expect(landscape()).toBe("bend");
    // The map has the whole view: nothing above or below it.
    expect(document.querySelector("header, footer")).toBeNull();
    expect(within(breadcrumb()).getByText("tgdrive")).toHaveAttribute("aria-current", "page");
    expect(fake.rivers[0]).toMatchObject({
      target: { server: RIVER_DOMAIN.server, domain: "tgdrive" },
      focus: null,
      layout: "journey",
      page_size: 4,
    });
  });

  it("says no drive is on this device, with Settings › Drives and a breadcrumb", async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    settingsUiStore.getState().clearReveal();
    fakeClient([]);
    render(<RiverView />);
    expect(await screen.findByText("No drive is on this device.")).toBeInTheDocument();
    const driveSettings = screen.getByRole("button", { name: "Settings › Drives" });
    expect(driveSettings).toBeInTheDocument();
    expect(within(breadcrumb()).getByText("No drive")).toBeInTheDocument();

    fireEvent.click(driveSettings);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "sync", focusId: null });
    settingsUiStore.getState().clearReveal();
  });

  it("opens waiting proposed texts right on their folder stone without Settings and closes on folder change (E02-REQ-06)", async () => {
    resetProposedTextsStoneForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    settingsUiStore.getState().clearReveal();
    fakeClient();
    const onChangedSpy = vi.fn();
    const FakeFolderTexts = ({
      at,
      onClose,
      onChanged,
    }: {
      at: { server: string; domain: string; folder: string; title: string };
      onClose: () => void;
      onChanged: () => void;
    }) => (
      <div data-testid="fake-folder-texts">
        <span>{`Review ${at.folder} (${at.domain})`}</span>
        <button type="button" onClick={onClose}>
          Back to folder
        </button>
        <button
          type="button"
          onClick={() => {
            onChangedSpy();
            onChanged();
          }}
        >
          Trigger change
        </button>
      </div>
    );
    const shell: JourneyShell = {
      ...desktopJourneyShell,
      folderTexts: async () => FakeFolderTexts,
    };
    // Seed a waiting folder matching RIVER_IDS.root's exact (server, domain, id) AND a colliding bare id on another server.
    proposedTextsStoneStore.getState().setFolders([
      {
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        id: RIVER_IDS.root,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.root}`,
        title: "Root",
        count: 4,
        newest: "j1",
        newestAtMs: 1_000,
      },
      {
        server: "https://other-server.example",
        domain: RIVER_DOMAIN.domain,
        id: RIVER_IDS.root,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.root}`,
        title: "Root",
        count: 9,
        newest: "j2",
        newestAtMs: 1_000,
      },
    ]);

    try {
      render(<RiverView shell={shell} />);
      const barButton = await screen.findByRole("button", { name: "4 texts wait for you" });
      expect(barButton).toBeInTheDocument();
      // Colliding entry from another server must NOT appear!
      expect(screen.queryByRole("button", { name: /9 texts wait/ })).toBeNull();

      fireEvent.click(barButton);
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(
        `Review ${RIVER_IDS.root} (${RIVER_DOMAIN.domain})`,
      );
      // Sort and Filter controls stay hidden while inline review is open.
      expect(screen.queryByLabelText("Sort files")).toBeNull();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(settingsUiStore.getState().reveal).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "Trigger change" }));
      expect(onChangedSpy).toHaveBeenCalledTimes(1);

      // Closing returns focus directly to the waiting-texts bar button (not the stone rim).
      fireEvent.click(screen.getByRole("button", { name: "Back to folder" }));
      expect(screen.queryByTestId("fake-folder-texts")).toBeNull();
      const restoredBar = await screen.findByRole("button", { name: "4 texts wait for you" });
      await waitFor(() => expect(restoredBar).toHaveFocus());

      // Reopen, clear waiting folders so none wait, and close: focus falls back to the stone button.
      fireEvent.click(restoredBar);
      expect(await screen.findByTestId("fake-folder-texts")).toBeInTheDocument();
      act(() => proposedTextsStoneStore.getState().setFolders([]));
      fireEvent.click(screen.getByRole("button", { name: "Back to folder" }));
      await waitFor(() => expect(button(RIVER_IDS.root)).toHaveFocus());
    } finally {
      resetProposedTextsStoneForTest();
    }
  });

  it("focuses Back to folder and closes on Escape when the lazy FolderTextsPanel chunk fails to load", async () => {
    const fake = fakeClient();
    const shell: JourneyShell = {
      ...desktopJourneyShell,
      folderTexts: async () => {
        throw new Error("chunk unavailable");
      },
    };
    proposedTextsStoneStore.getState().setFolders([
      {
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        id: RIVER_IDS.notes,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.notes}`,
        title: "Notes",
        count: 2,
        newest: "j1",
        newestAtMs: 1_000,
      },
    ]);
    try {
      await opened(fake, shell);
      // A folder with one above it, which an arrow on the map leads to.
      await travel(RIVER_IDS.notes);
      fireEvent.click(await screen.findByRole("button", { name: "2 texts wait for you" }));
      expect(await screen.findByText("This could not be loaded.")).toBeInTheDocument();
      const backBtn = screen.getByRole("button", { name: "Back to folder" });
      await waitFor(() => expect(backBtn).toHaveFocus());
      // An arrow here is not for the map, which would leave the folder by it.
      const asked = fake.rivers.length;
      fireEvent.keyDown(backBtn, { key: "ArrowLeft" });
      await act(async () => {});
      expect(fake.rivers).toHaveLength(asked);
      expect(screen.getByText("This could not be loaded.")).toBeInTheDocument();
      fireEvent.keyDown(backBtn, { key: "Escape" });
      expect(screen.queryByText("This could not be loaded.")).toBeNull();
      const restoredBar = await screen.findByRole("button", { name: "2 texts wait for you" });
      await waitFor(() => expect(restoredBar).toHaveFocus());
    } finally {
      resetProposedTextsStoneForTest();
    }
  });

  it("uncovers a hidden drive before opening inline proposed texts and cleans up on travel failure", async () => {
    resetRequestedPlaceForTest();
    const fake = fakeClient(RIVER_DRIVES);
    const secondDrive = RIVER_DRIVES[1];
    const FakeFolderTexts: NonNullable<
      Awaited<ReturnType<NonNullable<JourneyShell["folderTexts"]>>>
    > = ({ at, onClose }) => (
      <div data-testid="fake-folder-texts">
        <span>{`Review ${at.folder} (${at.domain})`}</span>
        <button type="button" onClick={onClose}>
          Back to folder
        </button>
      </div>
    );
    const shell: JourneyShell = {
      ...desktopJourneyShell,
      folderTexts: async () => FakeFolderTexts,
    };
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      render(<RiverView shell={shell} />);
      await screen.findByRole("list", { name: "All drives entries" });

      // Hide the second drive via its drive toggle pill.
      const toggle = within(screen.getByRole("group", { name: "Drives" })).getByRole("button", {
        name: secondDrive.domain,
      });
      fireEvent.click(toggle);
      await waitFor(() => expect(toggle).toHaveAttribute("aria-pressed", "false"));

      // Request proposed texts on a folder in the hidden second drive: River uncovers it and opens inline review.
      const targetId = TEAM_IDS.wiki;
      openProposedTexts({
        server: secondDrive.server,
        domain: secondDrive.domain,
        folder: targetId,
        link: `keeper://d/${secondDrive.domain}/node/${targetId}`,
        title: "Wiki",
      });
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(
        `Review ${targetId} (${secondDrive.domain})`,
      );
      expect(proposedTextsStoneStore.getState().openFolder).toMatchObject({
        server: secondDrive.server,
        domain: secondDrive.domain,
        folder: targetId,
      });

      // The folder is found, but the way to it fails: it says so, and nothing opens or stays waiting.
      fireEvent.click(screen.getByRole("button", { name: "Back to folder" }));
      expect(screen.queryByTestId("fake-folder-texts")).toBeNull();
      const askForSessions = () =>
        openProposedTexts({
          server: secondDrive.server,
          domain: secondDrive.domain,
          folder: TEAM_IDS.sessions,
          link: `keeper://d/${secondDrive.domain}/node/${TEAM_IDS.sessions}`,
          title: "Session records",
        });
      const drawn = fake.frame;
      // `locateLink` asks for a frame of one; what the map draws is asked for whole.
      fake.frame = (input) => {
        if (input.budget !== 1) throw STORAGE_FAILED;
        return drawn(input);
      };
      askForSessions();
      expect(await screen.findByRole("alert")).toHaveTextContent(STORAGE_FAILED.message);
      expect(proposedTextsStoneStore.getState().openFolder).toBeNull();

      fake.frame = drawn;
      askForSessions();
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(
        `Review ${TEAM_IDS.sessions} (${secondDrive.domain})`,
      );
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("opens a folder's proposed texts while another drive cannot be read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    resetRequestedPlaceForTest();
    const [first, second] = RIVER_DRIVES;
    const fake = fakeClient([first, second]);
    fake.frame = (input) => {
      if (input.target.domain === second.domain) throw STORAGE_FAILED;
      return riverFrame(input);
    };
    const shell: JourneyShell = {
      ...desktopJourneyShell,
      folderTexts: async () => (props) => <p data-testid="fake-folder-texts">{props.at.folder}</p>,
    };
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      render(<RiverView shell={shell} />);
      // The map is drawn, and says so of the other drive: that is no failed journey.
      expect(await screen.findByText(`keeper could not read ${second.domain} here.`)).toBeVisible();
      openProposedTexts({
        server: first.server,
        domain: first.domain,
        folder: RIVER_IDS.journal,
        link: `keeper://d/${first.domain}/node/${RIVER_IDS.journal}`,
        title: "Journal",
      });
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(RIVER_IDS.journal);
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  /** The texts of a folder as one line, with what the panel is told. */
  const texts: JourneyShell = {
    ...desktopJourneyShell,
    folderTexts: async () => (props) => (
      <div data-testid="fake-folder-texts">
        {`${props.at.folder}${props.several ? ` in ${props.at.domain}` : ""}`}
        <button type="button" onClick={props.onChanged}>
          Approve
        </button>
      </div>
    ),
  };
  const lead = (drive: DomainVm, folder: string) =>
    openProposedTexts({
      ...drive,
      folder,
      link: `keeper://d/${drive.domain}/node/${folder}`,
      title: folder,
    });

  it("opens the texts of a drive's own folder, which the map folds into its root", async () => {
    resetRequestedPlaceForTest();
    fakeClient([RIVER_DOMAIN, HOME_DOMAIN]);
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      render(<RiverView shell={texts} />);
      await screen.findByRole("list", { name: "All drives entries" });
      lead(HOME_DOMAIN, HOME_IDS.folder);
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(
        `${HOME_IDS.folder} in ${HOME_DOMAIN.domain}`,
      );
      expect(crumbs()).toEqual(["All drives"]);
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("reads the folder it stands on again after a decision, not where it last failed to go", async () => {
    resetRequestedPlaceForTest();
    const fake = fakeClient();
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      await opened(fake, texts);
      fake.fail = STORAGE_FAILED;
      fireEvent.click(button(RIVER_IDS.notes));
      await screen.findByRole("alert");
      fake.fail = null;
      lead(RIVER_DOMAIN, RIVER_IDS.root);
      expect(await screen.findByTestId("fake-folder-texts")).toHaveTextContent(RIVER_IDS.root);
      const asked = fake.rivers.length;
      fireEvent.click(screen.getByRole("button", { name: "Approve" }));
      await waitFor(() => expect(fake.rivers.length).toBeGreaterThan(asked));
      expect(last(fake.rivers)?.focus ?? RIVER_IDS.root).toBe(RIVER_IDS.root);
      await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river"));
      expect(screen.getByTestId("fake-folder-texts")).toBeInTheDocument();
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("lets a journey go on that began while a decision was on its way", async () => {
    resetRequestedPlaceForTest();
    const fake = fakeClient();
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      await opened(fake, texts);
      lead(RIVER_DOMAIN, RIVER_IDS.root);
      const approve = await screen.findByRole("button", { name: "Approve" });
      const { promise, open } = gate();
      fake.riverGate = promise;
      fireEvent.click(button(RIVER_IDS.notes));
      fireEvent.click(approve);
      fake.riverGate = null;
      open();
      await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("has the texts in Settings where the map has not their drive", async () => {
    resetRequestedPlaceForTest();
    fakeClient();
    homeStore.setState({ home: null, settled: true });
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      render(<RiverView shell={texts} />);
      await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
      act(() => {
        lead(HOME_DOMAIN, HOME_IDS.folder);
      });
      await waitFor(() => expect(primaryViewStore.getState().view).toBe("settings"));
      expect(askedTextsStore.getState().folder).toBe(HOME_IDS.folder);
      expect(screen.queryByRole("alert")).toBeNull();
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
      settingsUiStore.getState().clearReveal();
    }
  });

  it("gives the stone the focus when a lead finds nothing and nobody has it", async () => {
    resetRequestedPlaceForTest();
    fakeClient();
    primaryViewStore.setState({ view: RIVER_VIEW });
    try {
      render(<RiverView shell={texts} />);
      await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
      (document.activeElement as HTMLElement | null)?.blur();
      act(() => {
        landOnRiverNodeNow(`keeper://d/${HOME_DOMAIN.domain}/node/${HOME_IDS.folder}`);
      });
      expect(await screen.findByRole("alert")).toBeInTheDocument();
      await waitFor(() => expect(button(RIVER_IDS.root)).toHaveFocus());
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("shows a loading crumb while the drives are read, never 'No drive'", async () => {
    const fake = fakeClient();
    const domains = gate();
    fake.domainsGate = domains.promise;
    render(<RiverView />);
    expect(within(breadcrumb()).getByText("Reading drives…")).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(within(breadcrumb()).queryByText("No drive")).toBeNull();
    fake.domainsGate = null;
    await act(async () => domains.open());
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  });

  it("offers Retry when app.domains fails, and Retry asks it again", async () => {
    const fake = fakeClient();
    fake.domainsFail = { ...STORAGE_FAILED, message: "keeper could not list the drives." };
    render(<RiverView />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not list the drives.");
    // Not known to hold no drive: the crumb never says "No drive" here.
    expect(within(breadcrumb()).getByText("Reading drives…")).toBeInTheDocument();
    expect(within(breadcrumb()).queryByText("No drive")).toBeNull();
    fake.domainsFail = null;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(fake.domainAsks).toBe(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("has no choice of drive: several are one root, one drive says nothing of drives", async () => {
    const fake = await opened(fakeClient());
    expect(screen.queryByRole("combobox", { name: "Drive" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Drives" })).toBeNull();
    expect(document.querySelector(".journey-drive-mark")).toBeNull();
    // It listens once the first frame stands.
    await waitFor(() => expect(fake.watches).toHaveLength(1));
  });

  it("says the drive is not on this device when the graph is not here yet", async () => {
    const fake = fakeClient();
    fake.fail = {
      code: "UNAVAILABLE",
      reason: "graph_unavailable",
      message: "This domain's graph is not on this device yet.",
      retryable: true,
    };
    render(<RiverView />);
    expect(await screen.findByText("tgdrive is not on this device.")).toBeInTheDocument();
    expect(within(breadcrumb()).getByText("tgdrive")).toBeInTheDocument();
    // Once the graph arrives, Retry re-asks the root frame.
    fake.fail = null;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(last(fake.rivers)).toMatchObject({ focus: null, page_size: 4 });
    expect(screen.queryByText("tgdrive is not on this device.")).toBeNull();
  });

  it("reopens a refused watch on Retry, so the map follows changes once the graph is here", async () => {
    const fake = fakeClient();
    fake.watchRefused = true;
    fake.fail = {
      code: "UNAVAILABLE",
      reason: "graph_unavailable",
      message: "This domain's graph is not on this device yet.",
      retryable: true,
    };
    render(<RiverView />);
    await screen.findByText("tgdrive is not on this device.");
    // The watch opens in an effect after the sentence is drawn: on a busy machine, later than it.
    await waitFor(() => expect(fake.watches).toHaveLength(1));
    fake.fail = null;
    fake.watchRefused = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await waitFor(() => expect(fake.watches).toHaveLength(2));
    const count = fake.rivers.length;
    act(() => {
      fake.watches[1].onEvent({ domain: "tgdrive", revision: "next", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
  });
});

describe("travel (E02-REQ-11, E02-REQ-16, E02-REQ-47)", () => {
  it("walks Notes, Journal and 2026: one read per step, the bend, the bridge, the falls", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    expect(fake.rivers).toHaveLength(2);
    expect(fake.rivers[1]).toMatchObject({ focus: RIVER_IDS.notes, page_size: 4 });
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("parent");
    expect(within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("Parent")).toBeInTheDocument();
    expect(landscape()).toBe("bend");
    expect(places("right")).toHaveLength(4);

    await travel(RIVER_IDS.journal);
    expect(fake.rivers).toHaveLength(3);
    expect(fake.rivers[2]).toMatchObject({ focus: RIVER_IDS.journal, page_size: 5 });
    expect(landscape()).toBe("bridge");
    expect(places("right")).toHaveLength(5);
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("parent");

    await travel(RIVER_IDS.y2026);
    expect(fake.rivers).toHaveLength(4);
    expect(fake.rivers[3]).toMatchObject({ focus: RIVER_IDS.y2026, page_size: 4 });
    expect(landscape()).toBe("falls");
    expect(
      within(breadcrumb())
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
  });

  it("jumps back along the breadcrumb", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    fireEvent.click(within(breadcrumb()).getByRole("button", { name: "tgdrive" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river"));
    expect(last(fake.rivers)).toMatchObject({ focus: RIVER_IDS.root, page_size: 4 });
  });

  it("asks once more when a frame's depth holds another page size than the one asked", async () => {
    const fake = await opened(fakeClient());
    // Notes answered three levels deep (as a node reached from elsewhere would be): the bridge.
    fake.frame = (input) => {
      const frame = riverFrame(input);
      if (input.focus !== RIVER_IDS.notes) return frame;
      const [root, ...rest] = frame.path;
      return { ...frame, path: [root, { ...root, id: "n-between", title: "Between" }, ...rest] };
    };
    fake.rivers.length = 0;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(landscape()).toBe("bridge"));
    expect(fake.rivers.map((input) => input.page_size)).toEqual([4, 5]);
  });
});

describe("rows and display modes (E02-REQ-12, E02-REQ-13)", () => {
  it("lists 2026’s files on its stone with formats, never a leaf stone", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    // Names: Work's children by name.
    expect(
      within(stoneOf(RIVER_IDS.work) as HTMLElement).getByText("Pier schedule · Survey brief"),
    ).toBeInTheDocument();
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const year = stoneOf(RIVER_IDS.y2026) as HTMLElement;
    const rows = within(year).getAllByRole("link");
    expect(rows.slice(0, 4).map((row) => row.textContent)).toEqual([
      "Harbor walkMDHigh priority, File in the drive, 18 Dec",
      "Winter lightHTML, File in the drive, 16 Dec",
      "Pilot stationPDF, File in the drive, 13 Dec",
      "Jetty repairsTOML, File in the drive, 11 Dec",
    ]);
    // 0.14.2 E04-REQ-05: 2026 renders all 32 entries in the blended scrollable rock face inside the map.
    expect(within(year).getByTestId("journey-map-leaf-list")).toBeInTheDocument();
    expect(within(year).getByText("32 files")).toBeInTheDocument();
    for (const row of rows) {
      expect(stoneOf(row.dataset.row ?? "")).toBeNull();
    }
    // Selecting a row keeps it a row, and the breadcrumb ends with it (Flow A step 6).
    fireEvent.click(rows[0]);
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    expect(stoneOf(rows[0].dataset.row ?? "")).toBeNull();
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    expect(within(breadcrumb()).getByText("Harbor walk")).toHaveAttribute("aria-current", "page");
    // The focus's crumb deselects the row without a read.
    const asked = document.querySelectorAll("[data-row]").length;
    fireEvent.click(within(breadcrumb()).getByRole("button", { name: "2026" }));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
    expect(document.querySelectorAll("[data-row]")).toHaveLength(asked);
  });

  it("counts all direct items (collections and files) on the current stone", async () => {
    await opened(fakeClient());
    expect(
      within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("15 items"),
    ).toBeInTheDocument();
  });
});

describe("the pager (E02-REQ-14)", () => {
  it("pages Notes' eleven collections, disables its ends and reveals low priority", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const pager = screen.getByTestId("journey-pager");
    expect(within(pager).getByText("1–4 of 11 collections")).toBeInTheDocument();
    expect(within(pager).getByText("4 hidden by priority")).toBeInTheDocument();
    expect(within(pager).getByRole("button", { name: "Previous collections" })).toBeDisabled();
    fireEvent.click(within(pager).getByRole("button", { name: "Next collections" }));
    await waitFor(() =>
      expect(within(pager).getByText("5–7 of 11 collections")).toBeInTheDocument(),
    );
    expect(last(fake.rivers)).toMatchObject({ focus: RIVER_IDS.notes, page: 1, page_size: 4 });
    expect(within(pager).getByRole("button", { name: "Next collections" })).toBeDisabled();
    fireEvent.click(within(pager).getByRole("button", { name: "Reveal" }));
    await waitFor(() => expect(last(fake.rivers)?.min_priority).toBe("low"));
    await waitFor(() =>
      expect(within(pager).getByRole("button", { name: "Next collections" })).toBeEnabled(),
    );
    expect(within(pager).queryByRole("button", { name: "Reveal" })).toBeNull();
  });

  it("shows no pager on a focus without child collections", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    expect(screen.queryByTestId("journey-pager")).toBeNull();
    expect(screen.queryByText(/All 0 collections|0 of 0/)).toBeNull();
  });
});

describe("edges (E02-REQ-15)", () => {
  it("draws Contains solid and Links to dashed with an arrowhead, skipping undrawn ends", async () => {
    const fake = fakeClient();
    fake.frame = (input) => {
      const frame = riverFrame(input);
      const [a, b] = frame.banks[0]?.stones ?? [];
      return {
        ...frame,
        edges: [
          ...frame.edges,
          { id: "l1", relation: "okf:links_to", from: a, to: b, from_stone: a, to_stone: b },
          { id: "l2", relation: "okf:links_to", from: a, to: "x", from_stone: a, to_stone: "x" },
        ],
      };
    };
    await opened(fake);
    const paths = [...document.querySelectorAll<SVGPathElement>("path[data-edge]")];
    expect(paths.map((p) => p.dataset.edge)).not.toContain("l2");
    const links = paths.filter((p) => p.dataset.edge === "l1");
    expect(links).toHaveLength(1);
    expect(links[0].getAttribute("class")).toBe("journey-edge-links");
    expect(links[0].getAttribute("marker-end")).toBe("url(#journey-arrow-links)");
    expect(links[0].getAttribute("d")).toMatch(/^M [\d.]+ [\d.]+ C /);
    const contains = paths.filter((p) => p.getAttribute("class") === "journey-edge-contains");
    expect(contains).toHaveLength(4);
    const pills = [...document.querySelectorAll(".journey-pill")].map((p) => p.textContent);
    expect(pills.filter((p) => p === "Contains")).toHaveLength(4);
    expect(pills.filter((p) => p === "Links to")).toHaveLength(1);
  });
});

describe("the keyboard (E02-REQ-20)", () => {
  it("walks with → ↓ Enter ← Esc", async () => {
    await opened(fakeClient());
    const map = screen.getByRole("navigation", { name: "River map, tgdrive" });
    button(RIVER_IDS.root).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowRight" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement).toBe(button("n-sessions"));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    // Enter, as a key: the map opens the stone it is on.
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(map).toHaveAccessibleName("River map, tgdrive › Notes");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowLeft" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river"));
    // The newly expanded folder takes focus when the old face unmounts.
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.root)));
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("right");

    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(document.activeElement).toBe(button(RIVER_IDS.root));
  });

  it("moves through a stone's rows; Esc closes the inspector, then deselects", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    button(RIVER_IDS.y2026).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    expect(document.activeElement).toBe(rows[0]);
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement).toBe(rows[1]);
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    expect(rows[1]).toHaveAttribute("aria-current", "true");
    // Enter opens no inspector, a press does: I opens it, the first Escape closes it and keeps
    // the row selected, the second deselects the row.
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    fireEvent.keyDown(rows[1], { key: "i" });
    expect(await screen.findByRole("complementary", { name: "Inspector" })).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    expect(rows[1]).toHaveAttribute("aria-current", "true");
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(rows[1]).not.toHaveAttribute("aria-current");
  });
});

describe("step marks (E02-REQ-21, OKR-5)", () => {
  it("records one paint mark after each step's start mark", async () => {
    await opened(fakeClient());
    expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(0);
    let steps = 0;
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      await travel(id);
      steps += 1;
      await waitFor(() =>
        expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(steps),
      );
    }
    const starts = performance.getEntriesByName("journey.step.start");
    const paints = performance.getEntriesByName("journey.step.paint");
    expect(starts).toHaveLength(3);
    paints.forEach((paint, i) => {
      expect(paint.startTime).toBeGreaterThanOrEqual(starts[i].startTime);
      if (i + 1 < starts.length)
        expect(paint.startTime).toBeLessThanOrEqual(starts[i + 1].startTime);
    });
  });

  it("pairs each step's paint with its own start by step id, never cancelling an earlier paint", async () => {
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      next += 1;
      frames.set(next, callback);
      return next;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    await opened(fakeClient());
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // The second step settles before the browser draws the first.
    fireEvent.click(button(RIVER_IDS.journal));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(0);
    act(() => {
      for (const [id, callback] of [...frames]) {
        frames.delete(id);
        callback(performance.now());
      }
    });
    const step = (entry: PerformanceEntry) => (entry as PerformanceMark).detail?.step;
    const starts = performance.getEntriesByName("journey.step.start").map(step);
    const paints = performance.getEntriesByName("journey.step.paint").map(step);
    expect(starts).toHaveLength(2);
    expect(new Set(starts).size).toBe(2);
    expect(paints).toEqual(starts);
  });

  it("never throws when the timeline refuses a mark", async () => {
    vi.spyOn(performance, "mark").mockImplementation(() => {
      throw new Error("no timeline");
    });
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
  });
});

describe("a failed frame (E02-REQ-22, INV-14)", () => {
  it("keeps the last frame and the breadcrumb, says why, and Retry asks the same input", async () => {
    const fake = await opened(fakeClient());
    fake.fail = STORAGE_FAILED;
    fireEvent.click(button(RIVER_IDS.notes));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The drive's replica could not be read.");
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river");
    expect(within(breadcrumb()).getByText("tgdrive")).toBeInTheDocument();
    const failed = last(fake.rivers);
    fake.fail = null;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(last(fake.rivers)).toEqual(failed);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("a stale frame (INV-18, KD/AD-9)", () => {
  it("only notes what changes while it is quiet, and reads once when that is over", async () => {
    const fake = await opened(fakeClient());
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    const count = fake.rivers.length;
    const over = keepQuiet();
    act(() => {
      for (const revision of ["2", "3", "4"]) {
        fake.watches[0].onEvent({ domain: "tgdrive", revision, changed: [], more: false });
      }
    });
    await new Promise((done) => setTimeout(done, 60));
    expect(fake.rivers).toHaveLength(count);
    act(over);
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    await new Promise((done) => setTimeout(done, 60));
    expect(fake.rivers).toHaveLength(count + 1);
  });

  it("re-reads the current frame in place on a watch event, and reopens an ended watch once", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const count = fake.rivers.length;
    performance.clearMarks();
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)).toEqual(fake.rivers[count - 1]);
    expect(performance.getEntriesByName("journey.step.start")).toHaveLength(0);
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => fake.watches[0].onEnd?.(null));
    expect(fake.watches).toHaveLength(2);
    act(() => fake.watches[1].onEnd?.(null));
    expect(fake.watches).toHaveLength(2);
  });

  it("re-reads the frame on screen after a failed step, never the failed step's focus", async () => {
    const fake = await opened(fakeClient());
    fake.fail = STORAGE_FAILED;
    fireEvent.click(button(RIVER_IDS.notes));
    await screen.findByRole("alert");
    fake.fail = null;
    const count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: false });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)?.focus).toBeNull();
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river");
  });

  it("re-reads the step in flight when an event arrives during it, and paints once", async () => {
    const fake = await opened(fakeClient());
    const held = gate();
    fake.riverGate = held.promise;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.notes));
    const count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: false });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.notes);
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    await waitFor(() => expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(1));
    expect(performance.getEntriesByName("journey.step.start")).toHaveLength(1);
  });
});

describe("while a stone is read", () => {
  const going = () =>
    [...document.querySelectorAll<HTMLElement>("[data-going]")].map((one) => one.dataset.stone);

  it("marks what was pressed at once, through a watch event, until the stone is there", async () => {
    const fake = await opened(fakeClient());
    expect(going()).toEqual([]);
    const held = gate();
    fake.riverGate = held.promise;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(going()).toContain(RIVER_IDS.notes));
    const map = screen.getByRole("navigation", { name: /^River map/ });
    expect(map).toHaveAttribute("aria-busy", "true");
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    const count = fake.rivers.length;
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: false });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(going()).toContain(RIVER_IDS.notes);
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(going()).toEqual([]);
    expect(map).toHaveAttribute("aria-busy", "false");
  });

  it("marks nothing any more once it could not be read", async () => {
    const fake = await opened(fakeClient());
    fake.fail = STORAGE_FAILED;
    fireEvent.click(button(RIVER_IDS.notes));
    expect(await screen.findByRole("alert")).toHaveTextContent(STORAGE_FAILED.message);
    expect(going()).toEqual([]);
  });

  it("keeps the landscape of the wait under the first stone's until that one has come in", async () => {
    const fake = fakeClient();
    const held = gate();
    fake.riverGate = held.promise;
    render(<RiverView />);
    await screen.findByText("Reading the river map…");
    const landscapes = () => document.querySelectorAll(".journey-landscape").length;
    expect(landscapes()).toBe(1);
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(screen.queryByText("Reading the river map…")).toBeNull();
    expect(landscapes()).toBe(2);
    await waitFor(() => expect(landscapes()).toBe(1), { timeout: 4_000 });
  });
});

describe("focus (E02-REQ-20)", () => {
  it("never moves focus on a watch tick: the pager, or the page outside the map, keep it", async () => {
    const fake = await opened(fakeClient());
    // A key pressed in the map first: the person walks by keyboard, then leaves for the pager.
    button(RIVER_IDS.root).focus();
    fireEvent.keyDown(button(RIVER_IDS.root), { key: "ArrowRight" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    const next = within(screen.getByTestId("journey-pager")).getByRole("button", {
      name: "Next collections",
    });
    next.focus();
    let count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "tick-1", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(document.activeElement).toBe(next);
    next.blur();
    expect(document.activeElement).toBe(document.body);
    count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "tick-2", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(document.activeElement).toBe(document.body);
  });

  it("gives the current stone focus when a keyboard travel took the focused row away", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    // 2026 is a records stone on Journal's bank: focus one of its rows.
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "ArrowLeft" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // Notes' frame draws no 2026: the row went with it, and the river takes focus.
    expect(stoneOf(RIVER_IDS.y2026)).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.notes)));
  });
});

describe("the breadcrumb by keyboard (E02-REQ-10, E02-REQ-20)", () => {
  it("lands focus on the new focus stone after Enter on a crumb", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const notes = within(breadcrumb()).getByRole("button", { name: "Notes" });
    notes.focus();
    fireEvent.keyDown(notes, { key: "Enter" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // The crumb is the current crumb now, not a button: the river holds focus, never the page.
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.notes)));
  });

  it("deselects the row on Enter on the focus's own crumb, and gives the river focus", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    const reads = fake.rivers.length;
    const own = within(breadcrumb()).getByRole("button", { name: "2026" });
    own.focus();
    fireEvent.keyDown(own, { key: "Enter" });
    await waitFor(() => expect(rows[0]).not.toHaveAttribute("aria-current"));
    expect(within(breadcrumb()).queryByRole("button", { name: "2026" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.y2026)));
    expect(fake.rivers).toHaveLength(reads);
  });
});

describe("watch ticks are coalesced (INV-18, RJ/AD-11)", () => {
  it("reads at most twice for a burst of twenty ticks, and not at all for the revision on screen", async () => {
    const fake = await opened(fakeClient());
    const onScreen = riverFrame(last(fake.rivers) as GraphRiverInput).revision;
    let count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: onScreen, changed: [], more: false });
    });
    await act(async () => {});
    expect(fake.rivers).toHaveLength(count);
    const held = gate();
    fake.riverGate = held.promise;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      for (let tick = 1; tick <= 20; tick += 1) {
        fake.watches[0].onEvent({
          domain: "tgdrive",
          revision: `burst-${tick}`,
          changed: [],
          more: false,
        });
      }
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 2));
    await act(async () => {});
    count += 2;
    expect(fake.rivers).toHaveLength(count);
  });
});

describe("reduced motion (E02-REQ-41, RJ/AD-12)", () => {
  it("marks the view still when the system asks for reduced motion", async () => {
    // Replaced and put back by hand: the setup's `matchMedia` is a mock a spy's restore would empty.
    const original = window.matchMedia;
    window.matchMedia = (query: string) =>
      ({
        matches: query === "(prefers-reduced-motion: reduce)",
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }) as MediaQueryList;
    try {
      await opened(fakeClient());
      expect(screen.getByRole("region", { name: "River" })).toHaveAttribute(
        "data-motion",
        "reduce",
      );
    } finally {
      window.matchMedia = original;
    }
  });

  it("moves when the system does not ask for reduced motion", async () => {
    await opened(fakeClient());
    expect(screen.getByRole("region", { name: "River" })).toHaveAttribute("data-motion", "full");
  });
});

describe("axe (E02-REQ-44, OKR-7)", () => {
  it("finds no moderate, serious or critical violation", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const view = screen.getByRole("region", { name: "River" });
    expect(await axeSerious(view)).toEqual([]);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    expect(await axeSerious(view)).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    // The menu's code comes with its first press.
    await screen.findByRole("menu", {}, { timeout: 10_000 });
    expect(await axeSerious(view)).toEqual([]);
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /Inspector/ }));
    await waitFor(() => expect(document.querySelector("[data-edit]")).not.toBeNull());
    expect(await axeSerious(view)).toEqual([]);
    // The whole page is looked through several times: a loaded machine needs longer than for one wait.
  }, 30_000);
});

const JOURNAL_LINK = `keeper://d/tgdrive/node/${RIVER_IDS.journal}`;
const journalView = `keeper://view/journey?focus=${encodeURIComponent(JOURNAL_LINK)}`;

describe("new window (E02-REQ-32)", () => {
  beforeEach(() => {
    vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
  });

  it("Ctrl Enter on Journal, twice: one invoke per press, the same view link and title", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    button(RIVER_IDS.journal).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(2));
    expect(vi.mocked(journeyOpenWindow).mock.calls).toEqual([
      [journalView, "Journal"],
      [journalView, "Journal"],
    ]);
    // A chord never travels the map.
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river");
  });

  it("on a Journey row opens the leaf in a standalone file window", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter", metaKey: true });
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(journeyOpenWindow).toHaveBeenCalledWith(
      `keeper://view/journey?focus=${encodeURIComponent(`keeper://d/tgdrive/node/${RIVER_IDS.harborWalk}`)}`,
      "Harbor walk",
      "file",
    );
  });

  it("Options opens the current stone in its own window", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /Open current stone in new window/ }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(vi.mocked(journeyOpenWindow).mock.calls[0]?.[1]).toBe("Notes");
  });
});

describe("opening leaves inside keeper over the map (C1-REQ-11, C1-REQ-12, E02-REQ-34)", () => {
  beforeEach(() => {
    vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
    vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
    vi.mocked(filesReadonlyText)
      .mockReset()
      .mockImplementation(async (_domain, entryId) => ({
        text: riverLeafText(entryId) ?? "",
        truncated: false,
      }));
  });

  async function atYear(fake: Fake) {
    await opened(fake);
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    return within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
  }

  it("Options offers Open for a selected row only, and Enter on the selected row opens it inside keeper", async () => {
    const rows = await atYear(fakeClient());
    const options = screen.getByRole("button", { name: "Options" });
    fireEvent.click(options);
    expect(screen.queryByRole("menuitem", { name: /^Open Harbor walk/ })).toBeNull();
    fireEvent.click(options);
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    fireEvent.click(options);
    expect(screen.getByRole("menuitem", { name: /^Open Harbor walk\s*↵$/ })).toBeEnabled();
    expect(screen.getByRole("menuitem", { name: /Open Harbor walk in a window/ })).toBeEnabled();
    fireEvent.click(options);
    expect(screen.queryByTestId("file-workspace")).toBeNull();
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    const workspace = await screen.findByTestId("file-workspace");
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    fireEvent.click(await within(workspace).findByRole("button", { name: "Close viewer" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
  });

  it("opening a leaf inside keeper and closing keeps the map focus, selection, layout and page unchanged", async () => {
    const fake = fakeClient();
    const rows = await atYear(fake);
    fireEvent.click(rows[1]);
    const before = {
      focus: last(fake.rivers)?.focus,
      layout: last(fake.rivers)?.layout,
      page: last(fake.rivers)?.page,
      asked: fake.rivers.length,
      crumbs: crumbs(),
    };
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /^Open Winter light↵?$/ }));
    const workspace = await screen.findByTestId("file-workspace");
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    fireEvent.click(await within(workspace).findByRole("button", { name: "Back to river" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    expect(fake.rivers).toHaveLength(before.asked);
    expect(last(fake.rivers)?.focus).toBe(before.focus);
    expect(last(fake.rivers)?.layout).toBe(before.layout);
    expect(last(fake.rivers)?.page).toBe(before.page);
    expect(crumbs()).toEqual(before.crumbs);
    const after = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    expect(after[1]).toHaveAttribute("aria-current", "true");
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
  });
});

describe("the Web UI's binding (RJ/AD-14)", () => {
  it("offers no Open and opens no shell window without the shell", async () => {
    vi.mocked(journeyOpenWindow).mockClear();
    await opened(fakeClient(), null);
    await travel(RIVER_IDS.notes);
    expect(screen.queryByRole("button", { name: "Open" })).toBeNull();
    expect(screen.queryByRole("button", { name: "New window" })).toBeNull();
    button(RIVER_IDS.journal).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    expect(journeyOpenWindow).not.toHaveBeenCalled();
  });
});

describe("a detached window (E02-REQ-32, INV-14)", () => {
  it("starts at its focus with the breadcrumb from the root, and says the title", async () => {
    const fake = fakeClient();
    const onFocusTitle = vi.fn();
    render(
      <RiverView
        focus={{ domain: "tgdrive", server: RIVER_DOMAIN.server, node: RIVER_IDS.journal }}
        detached
        onFocusTitle={onFocusTitle}
      />,
    );
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    expect(fake.rivers[0]?.focus).toBe(RIVER_IDS.journal);
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal"]);
    expect(onFocusTitle).toHaveBeenLastCalledWith("Journal");
  });

  it("says a focus's domain is not on this device, with no Settings link", async () => {
    const fake = fakeClient();
    render(<RiverView focus={{ domain: "neuradrive", node: "n-1" }} detached />);
    expect(await screen.findByText("neuradrive is not on this device.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Settings › Drives" })).toBeNull();
    expect(fake.rivers).toHaveLength(0);
    // The breadcrumb and the map's landmark name the domain, never "Reading drives…".
    expect(crumbs()).toEqual(["neuradrive"]);
    expect(within(breadcrumb()).getByText("neuradrive")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("navigation", { name: "River map, neuradrive" })).toBeInTheDocument();
  });

  it("never follows a link opened in keeper's window", async () => {
    const fake = fakeClient();
    render(<RiverView focus={{ domain: "tgdrive", node: RIVER_IDS.journal }} detached />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    const asked = fake.rivers.length;
    act(() => {
      openedLinkStore.getState().keep({
        kind: "view",
        view: "journey",
        focus: { kind: "node", domain: "tgdrive", node: RIVER_IDS.y2026 },
      });
    });
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });
});

describe("a journey link opened in keeper's window (D1.3 hand-off)", () => {
  const to2026 = {
    kind: "view" as const,
    view: "journey",
    focus: {
      kind: "node" as const,
      server: RIVER_DOMAIN.server,
      domain: "tgdrive",
      node: RIVER_IDS.y2026,
    },
  };

  it("travels there, once per opened link", async () => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(to2026));
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
    const asked = fake.rivers.length;
    // The same store state again (a re-render, another subscriber) is not a new link.
    act(() => openedLinkStore.setState({ held: null }));
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });

  it("opens at a link that switched to the view before it mounted, and not again on a remount", async () => {
    openedLinkStore.getState().keep(to2026);
    const fake = fakeClient();
    const first = render(<RiverView />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
    expect(fake.rivers[0]?.focus).toBe(RIVER_IDS.y2026);
    first.unmount();
    const again = fakeClient();
    render(<RiverView />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(again.rivers[0]?.focus).toBeNull();
  });

  /** A link to `node`, as a card's Open hands it over. */
  const linkTo = (node: string) => ({ ...to2026, focus: { ...to2026.focus, node } });
  /** The rows shown as the picked one, or as one come back to. */
  const markedRows = () =>
    [
      ...document.querySelectorAll<HTMLElement>(
        '[data-row][aria-current="true"], .journey-face-row-selected [data-row], .journey-face-returned [data-row]',
      ),
    ].map((row) => row.dataset.row);
  /** Only `id`'s row is marked, and the cursor is on it. */
  const onlyRow = async (id: string) => {
    await waitFor(() => {
      expect(new Set(markedRows())).toEqual(new Set([id]));
      expect((document.activeElement as HTMLElement).dataset.row).toBe(id);
    });
  };

  it("selects the note a link opens, and no other row, with the map already open", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    // The person is on the first row of the very collection the note is in.
    const first = document.querySelector<HTMLElement>(`[data-row="${RIVER_IDS.harborWalk}"]`);
    fireEvent.click(first as HTMLElement);
    first?.focus();
    await onlyRow(RIVER_IDS.harborWalk);
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
    expect(crumbs().slice(0, 4)).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
  });

  it("selects the note a link opens from another stone, over a filter left there", async () => {
    await opened(fakeClient());
    fireEvent.click(screen.getByRole("button", { name: /^Filter in / }));
    fireEvent.change(document.querySelector("[data-filter-field]") as HTMLElement, {
      target: { value: "nothing is called this" },
    });
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    expect(document.querySelector("[data-filter-field]")).toBeNull();
  });

  it("selects the note of a link that opened the map", async () => {
    openedLinkStore.getState().keep(linkTo("f-2026-5"));
    fakeClient();
    render(<RiverView />);
    await onlyRow("f-2026-5");
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
  });

  it("travels to a collection a link opens with no row selected", async () => {
    await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    act(() => openedLinkStore.getState().keep(linkTo(RIVER_IDS.y2026)));
    await waitFor(() => expect(markedRows()).toEqual([]));
    act(() => openedLinkStore.getState().keep(linkTo(RIVER_IDS.journal)));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    await screen.findByRole("list", { name: "Journal entries" });
    expect(markedRows()).toEqual([]);
  });

  it("does not select the note again once the person has let it go", async () => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.harborWalk}"]`) as HTMLElement);
    const asked = fake.rivers.length;
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "next", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers.length).toBeGreaterThan(asked));
    await act(async () => {});
    expect(new Set(markedRows())).toEqual(new Set([RIVER_IDS.harborWalk]));
  });

  it("keeps the row picked after the same link was opened again and could not be read", async () => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    fake.fail = STORAGE_FAILED;
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await screen.findByRole("alert");
    fake.fail = null;
    fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.harborWalk}"]`) as HTMLElement);
    act(() =>
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "next", changed: [], more: true }),
    );
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    await act(async () => {});
    expect(new Set(markedRows())).toEqual(new Set([RIVER_IDS.harborWalk]));
  });

  /** The filter of the stone in sight, opened and written in by the person. */
  const filterFor = (text: string) => {
    fireEvent.click(screen.getByRole("button", { name: /^Filter in / }));
    const field = document.querySelector<HTMLInputElement>("[data-filter-field]");
    field?.focus();
    fireEvent.change(field as HTMLElement, { target: { value: text } });
  };
  /** The note's link opened once, then again when it could not be read. */
  const refusedAgain = async () => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    fake.fail = STORAGE_FAILED;
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await screen.findByRole("alert");
    fake.fail = null;
    return fake;
  };
  /** The drive changed: the map in sight is read again, and lands. */
  const readAgain = async (fake: Fake) => {
    act(() =>
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "next", changed: [], more: true }),
    );
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    await act(async () => {});
  };

  it("forgets a link that could not be read when the map is read again", async () => {
    const fake = await refusedAgain();
    await readAgain(fake);
    expect(markedRows()).toEqual([]);
  });

  it("leaves the filter begun after a link could not be read, and the focus in it", async () => {
    const fake = await refusedAgain();
    filterFor("harbor");
    await readAgain(fake);
    const field = document.querySelector("[data-filter-field]");
    expect(field).toHaveValue("harbor");
    expect(field).toHaveFocus();
    expect(markedRows()).toEqual([]);
  });

  it("selects the note of a link that could not be read once Retry reads it", async () => {
    await refusedAgain();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await onlyRow("f-2026-5");
  });

  /** Another note's link, in the same collection, on its way while the person does `choose`. */
  const whileOnItsWay = async (choose: () => void) => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-5")));
    await onlyRow("f-2026-5");
    const held = gate();
    fake.riverGate = held.promise;
    act(() => openedLinkStore.getState().keep(linkTo("f-2026-3")));
    await waitFor(() => expect(last(fake.rivers)?.focus).toBe("f-2026-3"));
    choose();
    fake.riverGate = null;
    await act(async () => held.open());
    await act(async () => {});
  };

  it("keeps the row picked while another note's link was on its way", async () => {
    await whileOnItsWay(() =>
      fireEvent.click(
        document.querySelector(`[data-row="${RIVER_IDS.harborWalk}"]`) as HTMLElement,
      ),
    );
    expect(new Set(markedRows())).toEqual(new Set([RIVER_IDS.harborWalk]));
  });

  it("keeps the filter begun while another note's link was on its way", async () => {
    await whileOnItsWay(() => filterFor("harbor"));
    const field = document.querySelector("[data-filter-field]");
    expect(field).toHaveValue("harbor");
    expect(field).toHaveFocus();
    expect(markedRows()).toEqual([]);
  });

  it("keeps the search begun while another note's link was on its way", async () => {
    const bar = () => screen.getByRole("searchbox", { name: /^Search / });
    await whileOnItsWay(() => {
      bar().focus();
      fireEvent.change(bar(), { target: { value: "harbor" } });
    });
    expect(bar()).toHaveValue("harbor");
    expect(bar()).toHaveFocus();
    expect(markedRows()).toEqual([]);
  });

  it("keeps the map walked and says in the error bar that a link's domain is not here", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const asked = fake.rivers.length;
    act(() =>
      openedLinkStore.getState().keep({
        ...to2026,
        focus: { ...to2026.focus, domain: "neuradrive" },
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("neuradrive is not on this device.");
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river");
    expect(crumbs()).toEqual(["tgdrive", "Notes"]);
    expect(fake.rivers).toHaveLength(asked);
    expect(screen.queryByRole("button", { name: "Settings › Drives" })).toBeNull();
  });

  it("says a link's domain is not here, naming it in the breadcrumb, before any drive is walked", async () => {
    openedLinkStore
      .getState()
      .keep({ ...to2026, focus: { ...to2026.focus, domain: "neuradrive" } });
    fakeClient();
    render(<RiverView />);
    expect(await screen.findByText("neuradrive is not on this device.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Settings › Drives" })).toBeInTheDocument();
    expect(crumbs()).toEqual(["neuradrive"]);
    expect(screen.getByRole("navigation", { name: "River map, neuradrive" })).toBeInTheDocument();
  });

  it("ignores a link to another view", async () => {
    const fake = await opened(fakeClient());
    const asked = fake.rivers.length;
    act(() => openedLinkStore.getState().keep({ kind: "view", view: "graph" }));
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });
});

describe("incoming during a step in flight (journey E02 S3)", () => {
  it("hides incoming links asked while Show's frame is still loading", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    fireEvent.click(document.querySelector(`[data-row="f-2026-0"]`) as HTMLElement);
    const row = () => document.querySelector(`[data-row="f-2026-0"]`) as HTMLElement;
    const ask = async (name: string) => {
      fireEvent.contextMenu(row(), { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name }));
    };
    const held = gate();
    fake.riverGate = held.promise;
    await ask("Show incoming links");
    await waitFor(() => expect(last(fake.rivers)?.selected).toBe("f-2026-0"));
    await ask("Hide incoming links");
    await waitFor(() => expect(last(fake.rivers)?.selected).toBeUndefined());
    fake.riverGate = null;
    await act(async () => held.open());
    fireEvent.contextMenu(row(), { clientX: 200, clientY: 200 });
    expect(
      await screen.findByRole("menuitem", { name: "Show incoming links" }),
    ).toBeInTheDocument();
    expect(places("source")).toHaveLength(0);
  });
});

describe("the writing stone", () => {
  beforeEach(() => {
    for (const [name, size] of [
      ["clientWidth", 1260],
      ["clientHeight", 910],
    ] as const) {
      vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
        return this.classList.contains("journey-plane") ? size : 0;
      });
    }
  });

  it("previews rows by keyboard without travelling and pages collections from that row", async () => {
    const fake = await opened(fakeClient());
    await waitFor(() => expect(places("right")[0]).toHaveTextContent("Journal"));
    expect(places("right")).toHaveLength(1);
    const first = screen.getByRole("link", { name: /^Notes/ });
    expect(first.closest(".writing-preview-row")).not.toBeNull();
    expect(first).not.toHaveAttribute("aria-current");
    act(() => first.focus());
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(places("right")[0]).toHaveTextContent("Session records");
    expect(first.closest(".writing-preview-row")).toBeNull();
    expect(document.activeElement?.closest(".writing-preview-row")).not.toBeNull();
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river");
    const pager = within(screen.getByTestId("journey-pager"));
    fireEvent.click(pager.getByRole("button", { name: "Previous collections" }));
    await waitFor(() => expect(places("right")[0]).toHaveTextContent("Notes"));
    fireEvent.click(within(places("right")[0]).getByRole("button", { name: "Open" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(places("parent")).toHaveLength(1);
    const parent = screen.getByRole("button", { name: /contains Notes$/ });
    expect(parent).toHaveAttribute("data-parent-edge");
    act(() => parent.focus());
    expect(parent).toHaveFocus();
    expect(pager.getByText("4 hidden by priority")).toBeInTheDocument();
    fireEvent.click(pager.getByRole("button", { name: "Reveal" }));
    await waitFor(() => expect(last(fake.rivers)?.min_priority).toBe("low"));
  });

  it("shows the file sentence, kind and date, and inspects in place", async () => {
    await opened(fakeClient());
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      await waitFor(() => expect(button(id)).toBeInTheDocument());
      await travel(id);
    }
    await waitFor(() => expect(places("right")[0]).toHaveTextContent("Fog over the pier"));
    const preview = places("right")[0];
    expect(preview).toHaveTextContent("MD");
    expect(preview).toHaveTextContent("File in the drive");
    expect(preview).toHaveTextContent("Modified");
    expect(preview.querySelector("time")).toHaveAttribute(
      "dateTime",
      new Date(
        riverViewNode({ target: RIVER_DOMAIN, node: RIVER_IDS.harborWalk }).times?.changed_ms ?? 0,
      ).toISOString(),
    );
    expect(within(preview).queryByRole("button", { name: "Copy where it leads" })).toBeNull();
    expect(within(preview).getByRole("button", { name: "Open" })).toBeInTheDocument();
    fireEvent.click(within(preview).getByRole("button", { name: "Inspect" }));
    expect(await screen.findByRole("complementary", { name: "Inspector" })).toBeInTheDocument();
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
    const light = screen.getByRole("button", { name: /Change light at the house/ });
    const name = light.getAttribute("aria-label");
    fireEvent.click(light);
    expect(light.getAttribute("aria-label")).not.toBe(name);
  });
});

describe("Ask about this across River, Preview, Stone, Menus, and Linux Alt+A (story 3.4)", () => {
  const savedDesktop = platformStore.getState().desktop;
  beforeEach(() => {
    platformStore.setState({
      desktop: { ...savedDesktop, chord: "linux" } as NonNullable<typeof savedDesktop>,
    });
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    for (const [name, size] of [
      ["clientWidth", 1260],
      ["clientHeight", 910],
    ] as const) {
      vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
        return this.classList.contains("journey-plane") ? size : 0;
      });
    }
  });
  afterEach(() => {
    platformStore.setState({ desktop: savedDesktop });
  });

  function makeShell(overrides: Partial<NonNullable<JourneyShell["conversation"]>> = {}) {
    const ask = vi.fn(async () => true);
    const shell: JourneyShell = {
      ...desktopJourneyShell,
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        linuxShortcuts: () => true,
        openInT3: vi.fn(async () => true),
        ask,
        ...overrides,
      },
    };
    return { ask, shell };
  }

  it("places Ask immediately after Open/Inspect in row, stone, and crumb menus without waiting on graph.view_node", async () => {
    const { ask, shell } = makeShell();
    const client = fakeClient();
    const baseClient = {
      call: async (op: string, input: unknown) => {
        if (op === "graph.view_node") return new Promise(() => {}); // hangs forever!
        if (op === "app.domains") return { domains: [RIVER_DOMAIN] };
        if (op === "graph.find") return findNodes(input as GraphFindInput);
        if (op === "graph.river") return client.frame(input as GraphRiverInput);
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(baseClient as unknown as CoreClient);
    await opened(client, shell);
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);

    // Row context menu has Ask immediately right after Open/Inspect even while graph.view_node hangs.
    const rowEl = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.contextMenu(rowEl, { clientX: 200, clientY: 200 });
    const rowItems = (await screen.findAllByRole("menuitem")).map((el) => el.textContent ?? "");
    const inspectIdx = rowItems.indexOf("Inspect");
    const askIdx = rowItems.findIndex((text) => text.includes("Ask about this…"));
    expect(inspectIdx).toBeGreaterThanOrEqual(0);
    expect(askIdx).toBe(inspectIdx + 1);
    fireEvent.click(screen.getByRole("menuitem", { name: /Ask about this…/ }));
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Harbor walk",
          link: `keeper://d/tgdrive/node/${RIVER_IDS.harborWalk}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );

    // Stone context menu has immediate Ask right after Inspect.
    ask.mockClear();
    fireEvent.contextMenu(stoneOf(RIVER_IDS.y2026) as HTMLElement, { clientX: 200, clientY: 200 });
    const stoneAsk = await screen.findByRole("menuitem", { name: /Ask about this…/ });
    expect(stoneAsk).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    fireEvent.click(stoneAsk);
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "2026",
          link: `keeper://d/tgdrive/node/${RIVER_IDS.y2026}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );

    // Crumb context menu has immediate Ask.
    ask.mockClear();
    const journalCrumb = within(breadcrumb()).getByRole("button", { name: "Journal" });
    fireEvent.contextMenu(journalCrumb, { clientX: 120, clientY: 40 });
    fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }));
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Journal",
          link: `keeper://d/tgdrive/node/${RIVER_IDS.journal}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );
  });

  it("renders stone and preview Ask icon actions and dispatches Linux Alt+A with focus-over-selection, AltGr pass-through, and held-key queueing", async () => {
    let releaseQueued: (() => void) | null = null;
    const afterKeysReleased = vi.fn((run: () => void) => {
      releaseQueued = run;
      return () => {
        if (releaseQueued === run) releaseQueued = null;
      };
    });
    const { ask, shell } = makeShell({ afterKeysReleased });
    await opened(fakeClient(), { ...shell, places: undefined });
    await waitFor(() => expect(button(RIVER_IDS.notes)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);

    // Stone Ask button & Preview Ask button both exist with accessible name and Linux shortcut.
    const stoneAsk = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getByRole("button", {
      name: "Ask about this…",
    });
    expect(stoneAsk).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    await waitFor(() => expect(places("right")[0]).toHaveTextContent("Fog over the pier"));
    const previewAsk = within(places("right")[0]).getByRole("button", {
      name: "Ask about this…",
    });
    expect(previewAsk).toHaveAttribute("aria-keyshortcuts", "Alt+A");

    // Select Harbor walk, then focus Winter light row: Alt+A resolves focused Winter light (wins over selection!).
    const walkRow = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    const lightRow = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.winterLight}"]`,
    ) as HTMLElement;
    fireEvent.click(walkRow);
    act(() => lightRow.focus());

    // Polish AltGr+A (ą) passes through untouched.
    const altGr = new KeyboardEvent("keydown", {
      key: "ą",
      code: "KeyA",
      altKey: true,
      modifierAltGraph: true,
      bubbles: true,
      cancelable: true,
    });
    lightRow.dispatchEvent(altGr);
    expect(altGr.defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();

    // Plain Alt+A queues via afterKeysReleased and does not call IPC until keys are released.
    const altA = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    lightRow.dispatchEvent(altA);
    expect(altA.defaultPrevented).toBe(true);
    expect(afterKeysReleased).toHaveBeenCalledTimes(1);
    expect(ask).not.toHaveBeenCalled();
    act(() => releaseQueued?.());
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Winter light",
          link: `keeper://d/tgdrive/node/${RIVER_IDS.winterLight}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );

    // Open DOM dialog blocks Alt+A.
    ask.mockClear();
    const dlg = document.createElement("div");
    dlg.setAttribute("role", "dialog");
    document.body.append(dlg);
    const blocked = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    lightRow.dispatchEvent(blocked);
    expect(blocked.defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();
    dlg.remove();
  });

  it("refuses Ask when two held servers share a domain", async () => {
    const { ask, shell } = makeShell();
    const dup: DomainVm = { server: "https://other.example", domain: RIVER_DOMAIN.domain };
    fakeClient([RIVER_DOMAIN, dup]);
    render(<RiverView shell={shell} />);
    await screen.findByRole("list", { name: "All drives entries" });
    const notesRow = await screen.findByRole("link", { name: /^Notes/ });
    fireEvent.contextMenu(notesRow, { clientX: 200, clientY: 200 });
    fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }));
    expect(
      await screen.findByText("This link could lead to more than one drive."),
    ).toBeInTheDocument();
    expect(ask).not.toHaveBeenCalled();
  });

  it("cancels cold ASK_HANDOFF and delayed subject imports on blur-and-refocus, pointer focus loss, or account change, rejects rebound Alt+A elements, and lets a fresh Ask succeed", async () => {
    let releaseQueued: (() => void) | null = null;
    const afterKeysReleased = vi.fn((run: () => void) => {
      releaseQueued = run;
      return () => {
        if (releaseQueued === run) releaseQueued = null;
      };
    });
    const ipcAsk = vi.fn(async (_subject?: unknown, _options?: unknown) => true);
    const ask = vi.fn(
      async (subject, options?: { actionId?: number; isCurrent?: () => boolean }) => {
        if (options?.isCurrent?.() === false) return false;
        if (subjectModule.formatAboutSubject(subject) === null) return false;
        return await ipcAsk(subject, options);
      },
    );
    const { shell } = makeShell({ afterKeysReleased, ask });
    await opened(fakeClient(), { ...shell, places: undefined });
    await waitFor(() => expect(button(RIVER_IDS.notes)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);

    // 1. Alt+A captures immutable target at keydown; rebinding the focused DOM element's data-row
    // to a different node before key release aborts cleanly with ZERO IPC!
    const lightRow = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.winterLight}"]`,
    ) as HTMLElement;
    act(() => lightRow.focus());
    const altA = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    lightRow.dispatchEvent(altA);
    expect(altA.defaultPrevented).toBe(true);
    // Simulate a reused DOM row element now naming Harbor walk instead of Winter light!
    lightRow.dataset.row = RIVER_IDS.harborWalk;
    act(() => releaseQueued?.());
    await Promise.resolve();
    expect(ipcAsk).not.toHaveBeenCalled();
    lightRow.dataset.row = RIVER_IDS.winterLight;

    // 2. Delay subject.ts formatter AFTER key release, blur window AND refocus the SAME element
    // before formatter resolves -> shared cancellation record blocks old IPC, then a fresh Ask succeeds!
    let finishDelayedSubject!: (mod: typeof subjectModule) => void;
    ask.mockImplementationOnce(async (subject, options) => {
      if (options?.isCurrent?.() === false) return false;
      const mod = await new Promise<typeof subjectModule>((resolve) => {
        finishDelayedSubject = resolve;
      });
      if (options?.isCurrent?.() === false) return false;
      if (mod.formatAboutSubject(subject) === null) return false;
      return await ipcAsk(subject, options);
    });
    act(() => lightRow.focus());
    lightRow.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "a",
        code: "KeyA",
        altKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
    act(() => releaseQueued?.());
    await waitFor(() => expect(finishDelayedSubject).toBeDefined());
    // Blur window AND refocus the exact same row before formatter resolves!
    window.dispatchEvent(new Event("blur"));
    act(() => lightRow.focus());
    await act(async () => {
      finishDelayedSubject(subjectModule);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(ipcAsk).not.toHaveBeenCalled();

    // Pointer Ask also checks document focus & blur right up to dispatch.
    let finishPointerSubject!: (mod: typeof subjectModule) => void;
    ask.mockImplementationOnce(async (subject, options) => {
      if (options?.isCurrent?.() === false) return false;
      const mod = await new Promise<typeof subjectModule>((resolve) => {
        finishPointerSubject = resolve;
      });
      if (options?.isCurrent?.() === false) return false;
      if (mod.formatAboutSubject(subject) === null) return false;
      return await ipcAsk(subject, options);
    });
    const stoneAskBtn = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getByRole("button", {
      name: "Ask about this…",
    });
    fireEvent.click(stoneAskBtn, { detail: 1 });
    act(() => releaseQueued?.());
    await waitFor(() => expect(finishPointerSubject).toBeDefined());
    const focusSpy = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    await act(async () => {
      finishPointerSubject(subjectModule);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(ipcAsk).not.toHaveBeenCalled();
    focusSpy.mockReturnValue(true);

    // Fresh subsequent Ask succeeds cleanly!
    fireEvent.click(stoneAskBtn, { detail: 1 });
    act(() => releaseQueued?.());
    await waitFor(() => expect(ipcAsk).toHaveBeenCalledTimes(1));
    ipcAsk.mockClear();

    // 3. Delay cold ASK_HANDOFF.load() and change account (still usable!) before resolving -> ZERO IPC!
    const realHandoff = ASK_HANDOFF.get();
    let resolveCold!: () => void;
    const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
    const loadSpy = vi.spyOn(ASK_HANDOFF, "load").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveCold = () => {
            getSpy.mockReturnValue(realHandoff);
            resolve();
          };
        }),
    );
    try {
      const walkRow = document.querySelector<HTMLElement>(
        `[data-row="${RIVER_IDS.harborWalk}"]`,
      ) as HTMLElement;
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }));
      expect(loadSpy).toHaveBeenCalled();
      // Account changes while ASK_HANDOFF is still loading!
      act(() =>
        accountsStore.getState().hydrateAll([
          {
            accountId: "acct-alt",
            userId: "@alt:example.org",
            homeserverUrl: "https://matrix.example.org",
            displayName: "Account 2",
            hueIndex: 0,
            provider: "matrix",
          } as unknown as Parameters<ReturnType<typeof accountsStore.getState>["addAccount"]>[0],
        ]),
      );
      await act(async () => {
        resolveCold();
        await Promise.resolve();
      });
      expect(ipcAsk).not.toHaveBeenCalled();

      // 4. Delay cold ASK_HANDOFF.load() and blur window before resolving -> ZERO IPC!
      getSpy.mockReturnValue(null);
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }));
      window.dispatchEvent(new Event("blur"));
      await act(async () => {
        resolveCold();
        await Promise.resolve();
      });
      expect(ipcAsk).not.toHaveBeenCalled();
    } finally {
      setSubjectLoaderForTest(null);
      getSpy.mockRestore();
      loadSpy.mockRestore();
      accountsStore.getState().clear();
    }
  });

  it("logs code-only errors with zero path/URI/stack canaries when real ASK_HANDOFF loader rejects via usePressed", async () => {
    const reported: unknown[] = [];
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    mockIPC((command, payload) => {
      if (command === "frontend_error_report") {
        reported.push(payload);
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });
    const loadErr = new Error(
      "Failed to fetch dynamically imported module: https://localhost/CANARY_PRESSED_PATH/ask-handoff.tsx",
    );
    loadErr.stack = "Error: CANARY_PRESSED_STACK at /Users/private/ask-handoff.tsx:5";
    const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
    const loadSpy = vi.spyOn(ASK_HANDOFF, "load").mockRejectedValue(loadErr);
    try {
      const { shell } = makeShell();
      await opened(fakeClient(), shell);
      await waitFor(() => expect(loadSpy).toHaveBeenCalled());
      await waitFor(() => expect(reported.length).toBeGreaterThan(0));
      const serialized = JSON.stringify({
        ui: document.body.textContent,
        reported,
        consoleErr: errorSpy.mock.calls,
        consoleWarn: warnSpy.mock.calls,
      });
      expect(serialized).toContain("part_load_failed");
      expect(serialized).not.toContain("CANARY_PRESSED_");
      expect(serialized).not.toContain("/Users/private");
      expect(serialized).not.toContain("ask-handoff.tsx");
    } finally {
      getSpy.mockRestore();
      loadSpy.mockRestore();
      errorSpy.mockRestore();
      warnSpy.mockRestore();
      clearMocks();
    }
  });

  it("dispatches Alt+A for cold unpinned conversation bank neighbours beside a drawn face while ignoring native focus, PR buttons, deleted, and failed-refresh links", async () => {
    await FEATURE_STONE.load();
    const { ask, shell } = makeShell();
    const coldNodeId = "n-cold-unpinned-never-visited";
    const coldLink = `keeper://d/${RIVER_DOMAIN.domain}/node/${coldNodeId}`;
    const staleLink = `keeper://d/${RIVER_DOMAIN.domain}/node/n-stale-failed-refresh`;
    // Build the conversation PlaceVm & bank links through the real `neighboursOf` + `conversationVm` producers!
    const realLinks = neighboursOf(
      {
        id: "t-1",
        title: "Cold thread",
        projectTitle: "Proj",
        machine: { here: true, environmentId: "env-local", label: "Local", oldMs: null },
        updatedAt: "2026-12-27T00:00:00Z",
        state: "idle",
      } as never,
      {
        kind: "node",
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        nodeId: coldNodeId,
        title: "Cold unpinned note",
        link: coldLink,
      },
      undefined,
      {
        nodes: [],
        pulls: [{ repository: "org/repo", number: 99, url: "https://github.com/org/repo/pull/99" }],
        partial: false,
      } as never,
      () => {},
    );
    const realConversation = conversationVm(
      {
        access: true,
        vm: {
          state: "ready",
          place: "inside",
          threadId: "t-1",
          environmentId: "env-local",
        } as never,
        opening: null,
        refusal: null,
      },
      null,
      [
        ...realLinks,
        {
          id: "bank-gone",
          verb: "Mentions",
          title: "Deleted note",
          icon: "file",
          drive: { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server },
          target: { to: "node", link: `keeper://d/${RIVER_DOMAIN.domain}/node/n-does-not-exist` },
        },
        {
          id: "bank-failed-refresh",
          verb: "Mentions",
          title: "Failed refresh note",
          icon: "file",
          drive: { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server },
          target: { to: "node", link: staleLink },
        },
      ],
    ) as PlaceVm;
    const conversationPlace: PlaceVm = {
      ...realConversation,
      face: {
        ...realConversation.face,
        draw: async () =>
          function MockDrawnFace() {
            return (
              <button type="button" data-testid="mock-drawn-face">
                Native T3 host
              </button>
            );
          },
      },
    };
    const port = placesPort([...placesFixture(0), conversationPlace], docFixture(0));
    const fake = fakeClient();
    const baseClient = coreClient();
    resetCoreClientForTest({
      ...baseClient,
      call: (async (operation: string, input: unknown) => {
        if (operation === "link.resolve" && (input as { link?: string })?.link === staleLink) {
          throw { code: "INTERNAL", message: "transient refresh error", retryable: true };
        }
        return baseClient.call(operation as never, input as never);
      }) as CoreClient["call"],
    });
    await opened(fake, { ...shell, places: port });

    // Open the drawn conversation stone via Places -> Conversation.
    fireEvent.click(document.querySelector(".journey-places") as HTMLElement);
    fireEvent.click(await screen.findByRole("button", { name: /^Conversation/ }));
    const drawnFace = await screen.findByTestId("mock-drawn-face");

    const pressAltA = (el: HTMLElement) => {
      act(() => el.focus());
      const ev = new KeyboardEvent("keydown", {
        key: "a",
        code: "KeyA",
        altKey: true,
        bubbles: true,
        cancelable: true,
      });
      el.dispatchEvent(ev);
      return ev;
    };

    // 1. Focus on drawn native face -> ignored.
    expect(pressAltA(drawnFace).defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();

    // 2. Focus on real PR bank button emitted by neighboursOf -> ignored.
    const prBtn = document.querySelector<HTMLElement>('[data-place-link^="pr:"]') as HTMLElement;
    expect(prBtn).not.toBeNull();
    expect(pressAltA(prBtn).defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();

    // 3. Focus on unresolved/deleted bank link -> ignored.
    const goneBtn = document.querySelector<HTMLElement>(
      '[data-place-link="bank-gone"]',
    ) as HTMLElement;
    expect(pressAltA(goneBtn).defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();

    // 4. Focus on bank link whose refresh failed without typed nodeRef -> ignored.
    const staleBtn = document.querySelector<HTMLElement>(
      '[data-place-link="bank-failed-refresh"]',
    ) as HTMLElement;
    expect(pressAltA(staleBtn).defaultPrevented).toBe(false);
    expect(ask).not.toHaveBeenCalled();

    // 5. Focus on cold unpinned verified node bank neighbour emitted by real neighboursOf (never visited in Atlas!) -> dispatches Ask!
    const nodeBtn = document.querySelector<HTMLElement>('[data-place-link="saved"]') as HTMLElement;
    expect(nodeBtn).not.toBeNull();
    expect(pressAltA(nodeBtn).defaultPrevented).toBe(true);
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Cold unpinned note",
          link: coldLink,
        },
        expect.objectContaining({
          actionId: expect.any(Number),
          isCurrent: expect.any(Function),
        }),
      ),
    );
  });

  it("preserves menu Ask across River focus restoration with real RiverMenu and followKeys, while cancelling unsolicited movement during handoff or formatter delays with zero retained listeners", async () => {
    await RIVER_MENU.load();
    const stopKeys = followKeys();
    const askCalls: Array<{ title: string; link: string }> = [];
    let formatterGate: Promise<typeof subjectModule> | null = null;
    const ask = vi.fn(
      async (subject: { title: string; link: string }, options?: { isCurrent?: () => boolean }) => {
        if (options?.isCurrent?.() === false) return false;
        const mod = formatterGate !== null ? await formatterGate : subjectModule;
        if (options?.isCurrent?.() === false) return false;
        if (mod.formatAboutSubject(subject) === null) return false;
        askCalls.push(subject);
        return true;
      },
    );
    const { shell } = makeShell({
      ask,
      afterKeysReleased,
    });
    await opened(fakeClient(), { ...shell, places: undefined });
    await waitFor(() => expect(button(RIVER_IDS.notes)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);

    const walkRow = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    const lightRow = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.winterLight}"]`,
    ) as HTMLElement;

    const trackListeners = () => {
      let nextId = 0;
      const live = new Map<number, string>();
      const byFn = new Map<unknown, Map<string, number[]>>();
      const origWinAdd = window.addEventListener.bind(window);
      const origWinRem = window.removeEventListener.bind(window);
      const origDocAdd = document.addEventListener.bind(document);
      const origDocRem = document.removeEventListener.bind(document);
      const isWatched = (target: string, type: string) =>
        (target === "win" && (type === "blur" || type === "keydown" || type === "keyup")) ||
        (target === "doc" &&
          (type === "visibilitychange" || type === "focusin" || type === "focusout"));
      const record = (
        target: string,
        type: string,
        fn: unknown,
        opts?: boolean | AddEventListenerOptions,
      ) => {
        if (!isWatched(target, type)) return;
        const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
        const k = `${target}:${type}:${cap ? "c" : "b"}`;
        const id = ++nextId;
        live.set(id, k);
        let map = byFn.get(fn);
        if (map === undefined) {
          map = new Map();
          byFn.set(fn, map);
        }
        const ids = map.get(k) ?? [];
        ids.push(id);
        map.set(k, ids);
        const sig = typeof opts === "object" && opts !== null ? opts.signal : undefined;
        sig?.addEventListener(
          "abort",
          () => {
            live.delete(id);
            const cur = map?.get(k);
            if (cur !== undefined) {
              const idx = cur.indexOf(id);
              if (idx >= 0) cur.splice(idx, 1);
            }
          },
          { once: true },
        );
      };
      const unrecord = (
        target: string,
        type: string,
        fn: unknown,
        opts?: boolean | EventListenerOptions,
      ) => {
        if (!isWatched(target, type)) return;
        const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
        const k = `${target}:${type}:${cap ? "c" : "b"}`;
        const ids = byFn.get(fn)?.get(k);
        const id = ids?.pop();
        if (id !== undefined) live.delete(id);
      };
      const winAddSpy = vi.spyOn(window, "addEventListener").mockImplementation(((
        type: string,
        fn: EventListenerOrEventListenerObject,
        opts?: boolean | AddEventListenerOptions,
      ) => {
        record("win", type, fn, opts);
        return origWinAdd(type, fn, opts);
      }) as typeof window.addEventListener);
      const winRemSpy = vi.spyOn(window, "removeEventListener").mockImplementation(((
        type: string,
        fn: EventListenerOrEventListenerObject,
        opts?: boolean | EventListenerOptions,
      ) => {
        unrecord("win", type, fn, opts);
        return origWinRem(type, fn, opts);
      }) as typeof window.removeEventListener);
      const docAddSpy = vi.spyOn(document, "addEventListener").mockImplementation(((
        type: string,
        fn: EventListenerOrEventListenerObject,
        opts?: boolean | AddEventListenerOptions,
      ) => {
        record("doc", type, fn, opts);
        return origDocAdd(type, fn, opts);
      }) as typeof document.addEventListener);
      const docRemSpy = vi.spyOn(document, "removeEventListener").mockImplementation(((
        type: string,
        fn: EventListenerOrEventListenerObject,
        opts?: boolean | EventListenerOptions,
      ) => {
        unrecord("doc", type, fn, opts);
        return origDocRem(type, fn, opts);
      }) as typeof document.removeEventListener);
      return {
        liveCount: () => live.size,
        restore: () => {
          winAddSpy.mockRestore();
          winRemSpy.mockRestore();
          docAddSpy.mockRestore();
          docRemSpy.mockRestore();
        },
      };
    };

    const listeners = trackListeners();
    try {
      // 1. Real RiverMenu + real lost() restoration + real followKeys() held Enter across menu removal,
      // including Enter auto-repeat events (`repeat: true`) arriving on the restored live row BEFORE keyup
      // for BOTH unselected AND selected rows, and BOTH warm AND delayed cold ASK_HANDOFF!
      const verifyHeldEnterWithRepeats = async (
        selectedBefore: boolean,
        delayedHandoff: boolean,
      ) => {
        askCalls.length = 0;
        const realHandoff = ASK_HANDOFF.get();
        let resolveHandoff: (() => void) | null = null;
        const getSpy = delayedHandoff ? vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null) : null;
        const loadSpy = delayedHandoff
          ? vi.spyOn(ASK_HANDOFF, "load").mockImplementation(
              () =>
                new Promise<void>((resolve) => {
                  resolveHandoff = () => {
                    getSpy?.mockReturnValue(realHandoff);
                    resolve();
                  };
                }),
            )
          : null;
        try {
          if (selectedBefore) {
            fireEvent.click(walkRow);
            await waitFor(() => expect(walkRow).toHaveAttribute("aria-current", "true"));
          } else {
            // Ensure walkRow is unselected before starting (first Escape may close Inspector).
            for (let i = 0; i < 3 && walkRow.getAttribute("aria-current") === "true"; i += 1) {
              fireEvent.keyDown(walkRow, { key: "Escape", code: "Escape" });
              fireEvent.keyUp(walkRow, { key: "Escape", code: "Escape" });
            }
            await waitFor(() => expect(walkRow).not.toHaveAttribute("aria-current"));
          }
          const selBefore = walkRow.getAttribute("aria-current");
          act(() => walkRow.focus());
          expect(document.activeElement).toBe(walkRow);
          fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
          const askItem = await screen.findByRole("menuitem", { name: /Ask about this…/ });
          // Arrow down from first menuitem to Ask about this… (releasing ArrowDown each step as real followKeys expects).
          for (let i = 0; i < 6 && document.activeElement !== askItem; i += 1) {
            fireEvent.keyDown(window, { key: "ArrowDown", code: "ArrowDown" });
            fireEvent.keyUp(window, { key: "ArrowDown", code: "ArrowDown" });
          }
          expect(document.activeElement).toBe(askItem);
          // Hold Enter down and select Ask via keyboard click (detail === 0).
          fireEvent.keyDown(askItem, { key: "Enter", code: "Enter" });
          fireEvent.click(askItem, { detail: 0 });
          // Menu unmounts and River's real lost() restores focus to walkRow while Enter is STILL held!
          await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
          await waitFor(() => expect(document.activeElement).toBe(walkRow));
          // Dispatch repeated Enter keydowns to the restored live row BEFORE keyup!
          fireEvent.keyDown(walkRow, { key: "Enter", code: "Enter", repeat: true });
          fireEvent.keyDown(walkRow, { key: "Enter", code: "Enter", repeat: true });
          // Selection and viewer MUST remain unchanged, and ZERO drafts before release!
          expect(walkRow.getAttribute("aria-current")).toBe(selBefore);
          expect(document.querySelector(".journey-file-box")).toBeNull();
          expect(askCalls).toEqual([]);
          if (delayedHandoff) {
            expect(resolveHandoff).not.toBeNull();
            await act(async () => {
              resolveHandoff?.();
              await Promise.resolve();
              await Promise.resolve();
            });
            // More repeated Enter keydowns AFTER cold handoff resolves and STILL BEFORE keyup!
            fireEvent.keyDown(walkRow, { key: "Enter", code: "Enter", repeat: true });
            expect(walkRow.getAttribute("aria-current")).toBe(selBefore);
            expect(document.querySelector(".journey-file-box")).toBeNull();
            expect(askCalls).toEqual([]);
          }
          // Release Enter -> dispatches EXACTLY ONE correct draft and cleans up all listeners!
          fireEvent.keyUp(walkRow, { key: "Enter", code: "Enter" });
          await waitFor(() =>
            expect(askCalls).toEqual([
              {
                title: "Harbor walk",
                link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.harborWalk}`,
              },
            ]),
          );
          expect(walkRow.getAttribute("aria-current")).toBe(selBefore);
          expect(document.querySelector(".journey-file-box")).toBeNull();
          expect(listeners.liveCount()).toBe(0);
        } finally {
          getSpy?.mockRestore();
          loadSpy?.mockRestore();
        }
      };

      await verifyHeldEnterWithRepeats(false, false);
      await verifyHeldEnterWithRepeats(true, false);
      await verifyHeldEnterWithRepeats(false, true);
      await verifyHeldEnterWithRepeats(true, true);

      // Clear selection before remaining scenarios (first Escape may close Inspector).
      for (let i = 0; i < 3 && walkRow.getAttribute("aria-current") === "true"; i += 1) {
        fireEvent.keyDown(walkRow, { key: "Escape", code: "Escape" });
        fireEvent.keyUp(walkRow, { key: "Escape", code: "Escape" });
      }
      await waitFor(() => expect(walkRow).not.toHaveAttribute("aria-current"));

      // 2. Pointer menu Ask with delayed cold ASK_HANDOFF.load():
      // (a) undisturbed -> 1 draft, 0 retained listeners;
      // (b) Tab elsewhere during delay -> 0 drafts, 0 retained listeners immediately;
      // (c) blur during delay -> 0 drafts, 0 retained listeners immediately.
      const realHandoff = ASK_HANDOFF.get();
      let resolveHandoff!: () => void;
      const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
      const loadSpy = vi.spyOn(ASK_HANDOFF, "load").mockImplementation(
        () =>
          new Promise<void>((resolve) => {
            resolveHandoff = () => {
              getSpy.mockReturnValue(realHandoff);
              resolve();
            };
          }),
      );
      try {
        askCalls.length = 0;
        act(() => walkRow.focus());
        fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
        fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
          detail: 1,
        });
        await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
        await waitFor(() => expect(document.activeElement).toBe(walkRow));
        await act(async () => {
          resolveHandoff();
          await Promise.resolve();
          await Promise.resolve();
        });
        await waitFor(() => expect(askCalls).toHaveLength(1));
        expect(listeners.liveCount()).toBe(0);

        // (b) Tab / focus elsewhere during cold ASK_HANDOFF delay!
        askCalls.length = 0;
        getSpy.mockReturnValue(null);
        act(() => walkRow.focus());
        fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
        fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
          detail: 1,
        });
        await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
        await waitFor(() => expect(document.activeElement).toBe(walkRow));
        act(() => lightRow.focus());
        expect(listeners.liveCount()).toBe(0);
        await act(async () => {
          resolveHandoff();
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(askCalls).toEqual([]);
        expect(listeners.liveCount()).toBe(0);

        // (c) Window blur during cold ASK_HANDOFF delay!
        getSpy.mockReturnValue(null);
        act(() => walkRow.focus());
        fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
        fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
          detail: 1,
        });
        await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
        await waitFor(() => expect(document.activeElement).toBe(walkRow));
        window.dispatchEvent(new Event("blur"));
        expect(listeners.liveCount()).toBe(0);
        await act(async () => {
          resolveHandoff();
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(askCalls).toEqual([]);
        expect(listeners.liveCount()).toBe(0);
      } finally {
        getSpy.mockRestore();
        loadSpy.mockRestore();
      }

      // 3. Pointer menu Ask with delayed subject.ts formatter (warm ASK_HANDOFF):
      // (a) undisturbed -> 1 draft, 0 retained listeners;
      // (b) Tab elsewhere during formatter delay -> 0 drafts, 0 retained listeners immediately;
      // (c) window blur during formatter delay -> 0 drafts, 0 retained listeners immediately.
      const deferFormatter = () => {
        let resolve!: (mod: typeof subjectModule) => void;
        formatterGate = new Promise<typeof subjectModule>((r) => {
          resolve = r;
        });
        return () => resolve(subjectModule);
      };

      askCalls.length = 0;
      let finishFmt = deferFormatter();
      act(() => walkRow.focus());
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
        detail: 1,
      });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(walkRow));
      await act(async () => {
        finishFmt();
        await Promise.resolve();
        await Promise.resolve();
      });
      await waitFor(() => expect(askCalls).toHaveLength(1));
      expect(listeners.liveCount()).toBe(0);

      askCalls.length = 0;
      finishFmt = deferFormatter();
      act(() => walkRow.focus());
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
        detail: 1,
      });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(walkRow));
      act(() => lightRow.focus());
      expect(listeners.liveCount()).toBe(0);
      await act(async () => {
        finishFmt();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(askCalls).toEqual([]);
      expect(listeners.liveCount()).toBe(0);

      finishFmt = deferFormatter();
      act(() => walkRow.focus());
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
        detail: 1,
      });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(walkRow));
      window.dispatchEvent(new Event("blur"));
      expect(listeners.liveCount()).toBe(0);
      await act(async () => {
        finishFmt();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(askCalls).toEqual([]);
      expect(listeners.liveCount()).toBe(0);
    } finally {
      formatterGate = null;
      listeners.restore();
      stopKeys();
    }
  });

  it("disposes real desktopConversation observers and authority subscriptions immediately on blur, focus movement, and watchdog timeout before delayed subject module resolves", async () => {
    await RIVER_MENU.load();
    await ASK_HANDOFF.load();
    const prevCompanion = companionStore.getState();
    companionStore.setState({
      on: true,
      status: {
        available: true,
        enabled: true,
        found: true,
        version: "1.0.0",
        connected: true,
        history: "keeping",
        reason: null,
        sentence: "Connected",
      },
    });

    const nativeOpens: Array<{ cmd: string; args: unknown }> = [];
    mockIPC((cmd, args) => {
      if (cmd === "companion_inside_open" || cmd === "companion_open") {
        nativeOpens.push({ cmd, args });
        return true;
      }
      // The line beside Options reads how the drives sync.
      if (cmd === "files_sync_overview") return overviewFixture();
      return undefined;
    });

    let resolveSubject: ((mod: typeof subjectModule) => void) | null = null;
    const armDelayedSubject = () => {
      resolveSubject = null;
      setSubjectLoaderForTest(
        () =>
          new Promise<typeof subjectModule>((resolve) => {
            resolveSubject = resolve;
          }),
      );
    };

    // Track exact live window/document observers and store subscriptions.
    const trackObservers = () => {
      let nextId = 0;
      const liveListeners = new Map<number, string>();
      const byFn = new Map<unknown, Map<string, number[]>>();
      const liveSubs = new Set<symbol>();
      const origWinAdd = window.addEventListener.bind(window);
      const origWinRem = window.removeEventListener.bind(window);
      const origDocAdd = document.addEventListener.bind(document);
      const origDocRem = document.removeEventListener.bind(document);
      const isWatched = (target: string, type: string) =>
        (target === "win" && (type === "blur" || type === "keeper:drives-changed")) ||
        (target === "doc" &&
          (type === "visibilitychange" || type === "focusin" || type === "focusout"));
      const rec = (
        target: string,
        type: string,
        fn: unknown,
        opts?: boolean | AddEventListenerOptions,
      ) => {
        if (!isWatched(target, type)) return;
        const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
        const k = `${target}:${type}:${cap ? "c" : "b"}`;
        const id = ++nextId;
        liveListeners.set(id, k);
        let map = byFn.get(fn);
        if (map === undefined) {
          map = new Map();
          byFn.set(fn, map);
        }
        const ids = map.get(k) ?? [];
        ids.push(id);
        map.set(k, ids);
        const sig = typeof opts === "object" && opts !== null ? opts.signal : undefined;
        sig?.addEventListener(
          "abort",
          () => {
            liveListeners.delete(id);
            const cur = map?.get(k);
            if (cur !== undefined) {
              const idx = cur.indexOf(id);
              if (idx >= 0) cur.splice(idx, 1);
            }
          },
          { once: true },
        );
      };
      const unrec = (
        target: string,
        type: string,
        fn: unknown,
        opts?: boolean | EventListenerOptions,
      ) => {
        if (!isWatched(target, type)) return;
        const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
        const k = `${target}:${type}:${cap ? "c" : "b"}`;
        const ids = byFn.get(fn)?.get(k);
        const id = ids?.pop();
        if (id !== undefined) liveListeners.delete(id);
      };
      const spies: Array<{ mockRestore(): void }> = [
        vi.spyOn(window, "addEventListener").mockImplementation(((
          type: string,
          fn: EventListenerOrEventListenerObject,
          opts?: boolean | AddEventListenerOptions,
        ) => {
          rec("win", type, fn, opts);
          return origWinAdd(type, fn, opts);
        }) as typeof window.addEventListener),
        vi.spyOn(window, "removeEventListener").mockImplementation(((
          type: string,
          fn: EventListenerOrEventListenerObject,
          opts?: boolean | EventListenerOptions,
        ) => {
          unrec("win", type, fn, opts);
          return origWinRem(type, fn, opts);
        }) as typeof window.removeEventListener),
        vi.spyOn(document, "addEventListener").mockImplementation(((
          type: string,
          fn: EventListenerOrEventListenerObject,
          opts?: boolean | AddEventListenerOptions,
        ) => {
          rec("doc", type, fn, opts);
          return origDocAdd(type, fn, opts);
        }) as typeof document.addEventListener),
        vi.spyOn(document, "removeEventListener").mockImplementation(((
          type: string,
          fn: EventListenerOrEventListenerObject,
          opts?: boolean | EventListenerOptions,
        ) => {
          unrec("doc", type, fn, opts);
          return origDocRem(type, fn, opts);
        }) as typeof document.removeEventListener),
      ];
      const watchStore = <TState,>(
        store: { subscribe: (listener: (state: TState, prevState: TState) => void) => () => void },
        name: string,
      ) => {
        const orig = store.subscribe.bind(store);
        spies.push(
          vi.spyOn(store, "subscribe").mockImplementation((listener) => {
            const sym = Symbol(name);
            liveSubs.add(sym);
            const off = orig(listener);
            return () => {
              liveSubs.delete(sym);
              off();
            };
          }),
        );
      };
      watchStore(companionStore, "companion");
      watchStore(accountsStore, "accounts");
      watchStore(accountStore, "account");
      watchStore(shellRegistryStore, "registry");
      return {
        listeners: () => liveListeners.size,
        subs: () => liveSubs.size,
        restore: () => {
          for (const spy of spies) spy.mockRestore();
        },
      };
    };

    const obs = trackObservers();
    try {
      // Part A: Full RiverView wired with the REAL desktopJourneyShell.conversation (desktopConversation)!
      fakeClient();
      const view = render(<RiverView shell={{ ...desktopJourneyShell, places: undefined }} />);
      await waitFor(() => expect(button(RIVER_IDS.notes)).toBeInTheDocument());
      await travel(RIVER_IDS.notes);
      await travel(RIVER_IDS.journal);
      await travel(RIVER_IDS.y2026);
      const walkRow = document.querySelector<HTMLElement>(
        `[data-row="${RIVER_IDS.harborWalk}"]`,
      ) as HTMLElement;
      const lightRow = document.querySelector<HTMLElement>(
        `[data-row="${RIVER_IDS.winterLight}"]`,
      ) as HTMLElement;
      const baseListeners = obs.listeners();
      const baseSubs = obs.subs();

      const startMenuAsk = async () => {
        armDelayedSubject();
        act(() => walkRow.focus());
        fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
        fireEvent.click(await screen.findByRole("menuitem", { name: /Ask about this…/ }), {
          detail: 1,
        });
        await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
        await waitFor(() => expect(resolveSubject).not.toBeNull());
        expect(obs.listeners()).toBeGreaterThan(baseListeners);
      };

      // River 1: Window blur while delayed subject module is pending -> ALL Ask listeners drop BEFORE resolve,
      // and resolving later produces 0 late drafts and 0 refusal banners!
      await startMenuAsk();
      window.dispatchEvent(new Event("blur"));
      expect(obs.listeners()).toBe(baseListeners);
      expect(obs.subs()).toBe(baseSubs);
      await act(async () => {
        resolveSubject?.(subjectModule);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(nativeOpens).toEqual([]);
      expect(screen.queryByRole("alert")).toBeNull();

      // River 2: Focus movement while delayed subject module is pending -> ALL Ask listeners drop BEFORE resolve!
      await startMenuAsk();
      act(() => lightRow.focus());
      expect(obs.listeners()).toBe(baseListeners);
      expect(obs.subs()).toBe(baseSubs);
      await act(async () => {
        resolveSubject?.(subjectModule);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(nativeOpens).toEqual([]);
      expect(screen.queryByRole("alert")).toBeNull();

      // River 3: Watchdog timeout while delayed subject module is pending -> ALL Ask listeners drop BEFORE resolve,
      // timeout sentence appears once, and resolving later produces 0 late drafts and NO ASK_NOT_OPENED refusal!
      act(() => walkRow.focus());
      fireEvent.contextMenu(walkRow, { clientX: 200, clientY: 200 });
      const timeoutItem = await screen.findByRole("menuitem", { name: /Ask about this…/ });
      vi.useFakeTimers();
      try {
        armDelayedSubject();
        fireEvent.click(timeoutItem, { detail: 1 });
        await act(async () => {
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(screen.queryByRole("menu")).toBeNull();
        expect(resolveSubject).not.toBeNull();
        expect(obs.listeners()).toBeGreaterThan(baseListeners);
        await act(async () => {
          vi.advanceTimersByTime(ASKS_WITHIN_MS);
          await Promise.resolve();
        });
        expect(obs.listeners()).toBe(baseListeners);
        expect(obs.subs()).toBe(baseSubs);
        expect(screen.getByRole("alert")).toHaveTextContent(ASK_TIMED_OUT);
        await act(async () => {
          resolveSubject?.(subjectModule);
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(nativeOpens).toEqual([]);
        expect(screen.getByRole("alert")).toHaveTextContent(ASK_TIMED_OUT);
        expect(screen.queryByText(ASK_NOT_OPENED)).toBeNull();
      } finally {
        vi.useRealTimers();
      }

      // Unmount RiverView -> ALL desktop authority subscriptions and listeners drop to absolute 0!
      view.unmount();
      expect(obs.listeners()).toBe(0);
      expect(obs.subs()).toBe(0);

      // Part B: Direct real desktopConversation + real askAbout from absolute 0 baseline ->
      // prove desktopConversation's own blur/visibilitychange/keeper:drives-changed listeners AND
      // all 4 store authority subscriptions (companion, accounts, account, registry) jump > 0 on ask
      // and drop to EXACTLY 0 BEFORE the delayed subject module resolves on blur, cancellation, and timeout!
      const subject = {
        title: "Harbor walk",
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.harborWalk}`,
      };
      const conv = desktopJourneyShell.conversation;
      expect(conv).toBeDefined();

      // Direct 1: Blur -> exact 0 listeners and exact 0 store subscriptions BEFORE resolve; 0 drafts, 0 refusals!
      const refuseBlur = vi.fn();
      armDelayedSubject();
      expect(askAbout(subject, conv, refuseBlur)).toBe(true);
      expect(resolveSubject).not.toBeNull();
      expect(obs.listeners()).toBeGreaterThan(0);
      expect(obs.subs()).toBe(4);
      window.dispatchEvent(new Event("blur"));
      expect(obs.listeners()).toBe(0);
      expect(obs.subs()).toBe(0);
      await act(async () => {
        resolveSubject?.(subjectModule);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(nativeOpens).toEqual([]);
      expect(refuseBlur).not.toHaveBeenCalled();

      // Direct 2: Caller cancellation (signal abort, as on focus move) -> exact 0 listeners & exact 0 store subs BEFORE resolve!
      const refuseCancel = vi.fn();
      const cancelAc = new AbortController();
      armDelayedSubject();
      expect(askAbout(subject, conv, refuseCancel, { signal: cancelAc.signal })).toBe(true);
      expect(resolveSubject).not.toBeNull();
      expect(obs.listeners()).toBeGreaterThan(0);
      expect(obs.subs()).toBe(4);
      cancelAc.abort();
      expect(obs.listeners()).toBe(0);
      expect(obs.subs()).toBe(0);
      await act(async () => {
        resolveSubject?.(subjectModule);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(nativeOpens).toEqual([]);
      expect(refuseCancel).not.toHaveBeenCalled();

      // Direct 3: Watchdog timeout -> exact 0 listeners & exact 0 store subs BEFORE resolve; 0 late drafts, only timeout banner!
      vi.useFakeTimers();
      try {
        const refuseTimeout = vi.fn();
        armDelayedSubject();
        expect(askAbout(subject, conv, refuseTimeout)).toBe(true);
        expect(resolveSubject).not.toBeNull();
        expect(obs.listeners()).toBeGreaterThan(0);
        expect(obs.subs()).toBe(4);
        await act(async () => {
          vi.advanceTimersByTime(ASKS_WITHIN_MS);
          await Promise.resolve();
        });
        expect(obs.listeners()).toBe(0);
        expect(obs.subs()).toBe(0);
        expect(refuseTimeout).toHaveBeenCalledTimes(1);
        expect(refuseTimeout).toHaveBeenCalledWith(ASK_TIMED_OUT);
        await act(async () => {
          resolveSubject?.(subjectModule);
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(nativeOpens).toEqual([]);
        expect(refuseTimeout).toHaveBeenCalledTimes(1);
      } finally {
        vi.useRealTimers();
      }
    } finally {
      setSubjectLoaderForTest(null);
      obs.restore();
      clearMocks();
      companionStore.setState(prevCompanion);
    }
  });

  it("closes a vanished bank-link relation note on same-stone refresh, keeps targeting B across deletion-before-B and reorder, restores focus to a surviving control, and unblocks Alt+A immediately", async () => {
    await Promise.all([FEATURE_STONE.load(), RELATION_NOTE.load()]);
    const { ask, shell } = makeShell();
    const listeners = new Set<() => void>();
    const makeConvPlace = (links: PlaceVm["face"]["links"]): PlaceVm => ({
      id: "conversation",
      title: "Conversation",
      icon: "agent",
      cloth: "jade",
      folders: [],
      reading: { tone: "quiet", text: "Ready" },
      face: {
        draw: async () =>
          function MockDrawnFace() {
            return (
              <div data-testid="vanish-drawn-face" tabIndex={-1} data-focus-home="">
                Native T3
              </div>
            );
          },
        acts: [],
        rows: [],
        empty: "",
        links,
      },
      ties: [],
    });
    const linkA = {
      id: "bank-a",
      verb: "Saved in",
      title: "Harbor walk",
      icon: "file" as const,
      drive: { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server },
      nodeRef: {
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        nodeId: RIVER_IDS.harborWalk,
        title: "Harbor walk",
      },
      target: {
        to: "node" as const,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.harborWalk}`,
      },
    };
    const linkB = {
      id: "bank-b",
      verb: "Mentions",
      title: "Winter light",
      icon: "file" as const,
      drive: { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server },
      nodeRef: {
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        nodeId: RIVER_IDS.winterLight,
        title: "Winter light",
      },
      target: {
        to: "node" as const,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.winterLight}`,
      },
    };
    const linkC = {
      id: "bank-c",
      verb: "Changed",
      title: "Dawn survey",
      icon: "file" as const,
      drive: { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server },
      nodeRef: {
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        nodeId: RIVER_IDS.dawnSurvey,
        title: "Dawn survey",
      },
      target: {
        to: "node" as const,
        link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.dawnSurvey}`,
      },
    };
    let currentPlaces: PlaceVm[] = [...placesFixture(0), makeConvPlace([linkA, linkB, linkC])];
    const basePort = placesPort(currentPlaces, docFixture(0));
    const livePort = {
      ...basePort,
      feeds: {
        get: () => currentPlaces,
        subscribe: (fn: () => void) => {
          listeners.add(fn);
          return () => {
            listeners.delete(fn);
          };
        },
      },
    };
    const updateLinks = (links: PlaceVm["face"]["links"]) => {
      currentPlaces = [...placesFixture(0), makeConvPlace(links)];
      act(() => {
        for (const fn of listeners) fn();
      });
    };

    await opened(fakeClient(), { ...shell, places: livePort });
    fireEvent.click(document.querySelector(".journey-places") as HTMLElement);
    fireEvent.click(await screen.findByRole("button", { name: /^Conversation/ }));
    await screen.findByTestId("vanish-drawn-face");

    // Open B's relation note in [A, B, C] ("Conversation mentions Winter light").
    const edgeButtonB = await screen.findByRole("button", {
      name: /Conversation mentions Winter light/i,
    });
    fireEvent.click(edgeButtonB);
    const dialogB = await screen.findByRole("dialog", {
      name: /Conversation mentions Winter light/i,
    });
    expect(dialogB).toBeInTheDocument();

    // (a) Remove A on the same stone -> [B, C]: note MUST still target B (NEVER switch to C!).
    updateLinks([linkB, linkC]);
    await waitFor(() => {
      const dlg = screen.getByRole("dialog", { name: /Conversation mentions Winter light/i });
      expect(dlg).toHaveTextContent("Winter light");
      expect(dlg).not.toHaveTextContent("Dawn survey");
    });

    // (b) Reorder [B, C] -> [C, B]: note MUST still target B (NEVER switch to C!).
    updateLinks([linkC, linkB]);
    await waitFor(() => {
      const dlg = screen.getByRole("dialog", { name: /Conversation mentions Winter light/i });
      expect(dlg).toHaveTextContent("Winter light");
      expect(dlg).not.toHaveTextContent("Dawn survey");
    });

    // (c) Remove B -> [C]: note MUST close cleanly with focus on a surviving control (NOT document.body!).
    updateLinks([linkC]);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: /Conversation mentions Winter light/i }),
      ).toBeNull(),
    );
    expect(document.activeElement).not.toBeNull();
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement?.isConnected).toBe(true);
    expect(document.activeElement?.matches("[data-focus-home]")).toBe(true);

    // Re-adding B on a subsequent same-stone refresh MUST NOT make the closed note reappear!
    updateLinks([linkC, linkB]);
    await Promise.resolve();
    expect(
      screen.queryByRole("dialog", { name: /Conversation mentions Winter light/i }),
    ).toBeNull();

    // Alt+A IMMEDIATELY works on the remaining eligible bank neighbour C!
    const stayBtn = document.querySelector<HTMLElement>(
      '[data-place-link="bank-c"]',
    ) as HTMLElement;
    act(() => stayBtn.focus());
    const altA = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    stayBtn.dispatchEvent(altA);
    expect(altA.defaultPrevented).toBe(true);
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Dawn survey",
          link: `keeper://d/${RIVER_DOMAIN.domain}/node/${RIVER_IDS.dawnSurvey}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );
  });

  it("installs zero companion listeners, subscriptions, loaders, or queries under phone, tablet, or detached shells including across ordinary file leaves", async () => {
    await OPEN_FILE.load();
    // Keeperbook's door listens to the account from its load on: it is here before anything is
    // counted. The shell's corner reads the account for itself, whenever it has come: it stays away.
    await import("@/lib/keeperbook/session/open-page");
    const loadSpy = vi.spyOn(ASK_HANDOFF, "load");
    const subHandoffSpy = vi.spyOn(ASK_HANDOFF, "subscribe");
    const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
    const addListenerSpy = vi.spyOn(window, "addEventListener");
    const docAddListenerSpy = vi.spyOn(document, "addEventListener");
    const accountsSubSpy = vi.spyOn(accountsStore, "subscribe");
    const accountSubSpy = vi.spyOn(accountStore, "subscribe");
    const registrySubSpy = vi.spyOn(shellRegistryStore, "subscribe");
    const companionSubSpy = vi.spyOn(companionStore, "subscribe");
    let storeSubCount = 0;
    const origCreateFrameStore = frameStoreMod.createFrameStore;
    const createStoreSpy = vi.spyOn(frameStoreMod, "createFrameStore").mockImplementation((on) => {
      const store = origCreateFrameStore(on);
      const origSub = store.subscribe;
      return {
        ...store,
        subscribe(changed) {
          storeSubCount += 1;
          return origSub(changed);
        },
      };
    });
    const ipcCommands: string[] = [];
    mockIPC((command) => {
      ipcCommands.push(command);
      return Promise.resolve(null);
    });
    try {
      // Measure baseline shellRegistryStore subscriptions of a bare River view (e.g. SearchBar commands).
      registrySubSpy.mockClear();
      const bareClient = fakeClient();
      const bareView = render(<RiverView shell={{ LeafViewer: () => null, places: undefined }} />);
      await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
      const bareRegistrySubs = registrySubSpy.mock.calls.length;
      bareView.unmount();
      void bareClient;

      for (const [label, shell, detached] of [
        ["phone", phoneJourneyShell, false],
        ["tablet", tabletJourneyShell, false],
        ["detached", detachedJourneyShell, true],
      ] as const) {
        addListenerSpy.mockClear();
        docAddListenerSpy.mockClear();
        subHandoffSpy.mockClear();
        accountsSubSpy.mockClear();
        accountSubSpy.mockClear();
        registrySubSpy.mockClear();
        companionSubSpy.mockClear();
        ipcCommands.length = 0;
        storeSubCount = 0;

        let resolveLeave: ((may: boolean) => void) | null = null;
        function OrdinaryLeaveViewer({ frame }: LeafViewerProps) {
          useEffect(() => {
            frame?.say({
              title: { text: "Harbor walk" },
              canLeave: () =>
                new Promise<boolean>((resolve) => {
                  resolveLeave = resolve;
                }),
            });
          }, [frame]);
          return <div data-testid="ordinary-leave-viewer">Viewer</div>;
        }

        const fake = fakeClient();
        const calledOps: string[] = [];
        const wrappedClient = {
          call: async (op: string, input: unknown) => {
            calledOps.push(op);
            if (op === "app.domains") return { domains: [RIVER_DOMAIN] };
            if (op === "graph.find") return findNodes(input as GraphFindInput);
            if (op === "graph.river") return fake.frame(input as GraphRiverInput);
            if (op === "graph.view_node") return riverViewNode(input as ViewNode);
            throw {
              code: "NOT_FOUND",
              reason: "unknown_operation",
              message: "no",
              retryable: false,
            };
          },
          watch: () => ({ started: Promise.resolve(), stop() {} }),
          describe: () => Promise.reject(new Error("unused")),
        };
        resetCoreClientForTest(wrappedClient as unknown as CoreClient);
        const view = render(
          <RiverView
            shell={{
              ...shell,
              LeafViewer: OrdinaryLeaveViewer,
              places: undefined,
              Corner: undefined,
            }}
            detached={detached}
          />,
        );
        await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());

        expect(shell.conversation?.ask, `${label} ask`).toBeUndefined();
        expect(shell.conversation?.aboutSection, `${label} aboutSection`).toBeUndefined();
        expect(shell.conversation?.openAboutRow, `${label} openAboutRow`).toBeUndefined();
        expect(loadSpy, `${label} must never load ASK_HANDOFF`).not.toHaveBeenCalled();
        expect(
          subHandoffSpy,
          `${label} must never subscribe to ASK_HANDOFF`,
        ).not.toHaveBeenCalled();
        expect(
          addListenerSpy.mock.calls.filter(([type]) => type === "keeper:drives-changed"),
          `${label} must not attach keeper:drives-changed`,
        ).toEqual([]);
        expect(accountsSubSpy, `${label} accountsStore`).not.toHaveBeenCalled();
        expect(accountSubSpy, `${label} accountStore`).not.toHaveBeenCalled();
        expect(
          registrySubSpy.mock.calls.length,
          `${label} adds zero companion shellRegistryStore subscriptions`,
        ).toBeLessThanOrEqual(bareRegistrySubs);
        expect(companionSubSpy, `${label} companionStore`).not.toHaveBeenCalled();
        expect(calledOps).not.toContain("companion.about_node");
        expect(ipcCommands.filter((c) => c.startsWith("companion"))).toEqual([]);

        // Exercise an ACTUAL ordinary file leave on detached and phone surfaces!
        if (label === "detached" || label === "phone") {
          await travel(RIVER_IDS.notes);
          await travel(RIVER_IDS.journal);
          await travel(RIVER_IDS.y2026);
          const walkRow = await waitFor(() => {
            const el = document.querySelector<HTMLElement>(`[data-row="${RIVER_IDS.harborWalk}"]`);
            if (el === null) throw new Error("missing walk row");
            return el;
          });
          fireEvent.doubleClick(walkRow);
          await screen.findByTestId("ordinary-leave-viewer");

          // Snapshot baseline BEFORE starting the ordinary leave.
          const subsBeforeLeave = storeSubCount;
          docAddListenerSpy.mockClear();
          subHandoffSpy.mockClear();

          // Start ordinary leave via the file bar's Back button (leaves pending while canLeave awaits).
          const fileBox = document.querySelector<HTMLElement>("[data-file-box]") as HTMLElement;
          fireEvent.click(within(fileBox).getByRole("button", { name: /Back/i }));
          await waitFor(() => expect(resolveLeave).not.toBeNull());

          // DURING ordinary leave: ZERO document capture focusin listeners, ZERO ASK_HANDOFF subscribers,
          // and ZERO extra frame-store subscriptions!
          const captureFocusAddsDuring = docAddListenerSpy.mock.calls.filter(
            ([type, , opts]) =>
              type === "focusin" &&
              (opts === true ||
                (typeof opts === "object" && opts !== null && opts.capture === true)),
          );
          expect(captureFocusAddsDuring, `${label} capture focusin during leave`).toEqual([]);
          expect(storeSubCount, `${label} store subs during leave`).toBe(subsBeforeLeave);
          expect(subHandoffSpy, `${label} ASK_HANDOFF subs during leave`).not.toHaveBeenCalled();

          // Settle the ordinary leave cleanly and re-assert!
          await act(async () => {
            resolveLeave?.(true);
            resolveLeave = null;
            await Promise.resolve();
            await Promise.resolve();
          });
          await waitFor(() => expect(screen.queryByTestId("ordinary-leave-viewer")).toBeNull());
          const captureFocusAddsAfter = docAddListenerSpy.mock.calls.filter(
            ([type, , opts]) =>
              type === "focusin" &&
              (opts === true ||
                (typeof opts === "object" && opts !== null && opts.capture === true)),
          );
          expect(captureFocusAddsAfter, `${label} capture focusin after leave`).toEqual([]);
          expect(storeSubCount, `${label} store subs after leave`).toBe(subsBeforeLeave);
          expect(subHandoffSpy, `${label} ASK_HANDOFF subs after leave`).not.toHaveBeenCalled();
        }

        if (detached) {
          expect(typeof shell.conversation?.openInT3).toBe("function");
          expect(typeof shell.conversation?.localEnvironment).toBe("function");
          expect(typeof shell.conversation?.canChat).toBe("function");
          expect(typeof shell.conversation?.chat).toBe("function");
        }
        view.unmount();
      }
    } finally {
      getSpy.mockRestore();
      loadSpy.mockRestore();
      subHandoffSpy.mockRestore();
      addListenerSpy.mockRestore();
      docAddListenerSpy.mockRestore();
      accountsSubSpy.mockRestore();
      accountSubSpy.mockRestore();
      registrySubSpy.mockRestore();
      companionSubSpy.mockRestore();
      createStoreSpy.mockRestore();
      clearMocks();
    }
  });
});
