/**
 * What the dialog says and offers where something new waits in the drive's inbox (graph-modules E04):
 * the place it is meant for, `Put it there now`, and files added from the map. What each does on the
 * drive is `drive-actions.test.ts`'s.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { ripe } from "@/test/ripe";
import * as actions from "./drive-actions";
import * as inboxDropActions from "./inbox-drop-actions";
import { JourneyActionDialog, type JourneyActionRequest } from "./journey-action-dialog";

vi.mock("./drive-actions", async (original) => ({
  ...(await original<typeof actions>()),
  destinationOf: vi.fn(),
  driveNameOf: vi.fn(),
  createDriveFile: vi.fn(),
  addDriveFiles: vi.fn(),
  planDeleteJourneyNode: vi.fn(),
  deleteJourneyNode: vi.fn(),
}));
vi.mock("./inbox-drop-actions", async (original) => ({
  ...(await original<typeof inboxDropActions>()),
  resolveInboxDestination: vi.fn(),
  finalizeUploadedPaths: vi.fn(),
}));

const DOMAIN = { server: "https://hq.example", domain: "tgdrive" };
const client = {} as CoreClient;
const folder = { entryId: "e-new", drive: "main", path: "inbox/new" };
const made = (name: string) => ({
  kind: "file" as const,
  name,
  entryId: "e-1",
  nodeId: "n-1",
  path: `inbox/new/${name}`,
});

function open(kind: "create-file" | "add-files" = "create-file") {
  const request: JourneyActionRequest = { kind, parentId: "notes", parentTitle: "Notes" };
  const onComplete = vi.fn();
  const onClose = vi.fn();
  render(
    <JourneyActionDialog
      request={request}
      client={client}
      domain={DOMAIN}
      onClose={onClose}
      onComplete={onComplete}
    />,
  );
  return { onComplete, onClose };
}
const button = (name: string) => screen.queryByRole("button", { name });
const type = (name: string) =>
  fireEvent.change(screen.getByLabelText(/File name/), { target: { value: name } });

beforeEach(() => {
  vi.mocked(actions.destinationOf).mockResolvedValue({ folder, meantFor: "notes", waits: true });
  vi.mocked(actions.createDriveFile).mockResolvedValue(made("Idea.md"));
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("a page of Keeperbook", () => {
  it("is offered for another name with its whole ending outside the selection", async () => {
    vi.mocked(actions.driveNameOf).mockResolvedValue("North ridge.page.html");
    const node = { id: "n-1", title: "North ridge", kind: "Resource" } as GraphRiverNodeVm;
    render(
      <JourneyActionDialog
        request={{ kind: "rename", node, currentName: node.title }}
        client={client}
        domain={DOMAIN}
        onClose={vi.fn()}
        onComplete={vi.fn()}
      />,
    );
    const field = await screen.findByDisplayValue<HTMLInputElement>("North ridge.page.html");
    await waitFor(() =>
      expect(field.value.slice(field.selectionStart ?? 0, field.selectionEnd ?? 0)).toBe(
        "North ridge",
      ),
    );
  });
});

describe("a file that was named by its entry", () => {
  const node = { id: "n-2", title: "week 1", kind: "Resource" } as GraphRiverNodeVm;
  const plan = { question: "Delete it?", detail: "", refusal: null, driveTarget: null };
  const file = { question: "Delete it?", bare: false } as actions.FileToDelete;
  it.each([
    ["tells the map to leave its node", false, 1],
    ["leaves the map as it is where the node stands for another file", true, 0],
  ])("%s once it is deleted", async (_, isOtherNode, told) => {
    vi.mocked(actions.planDeleteJourneyNode).mockResolvedValue(plan);
    vi.mocked(actions.deleteJourneyNode).mockResolvedValue({ proposed: false, isOtherNode });
    const [onClose, onComplete] = [vi.fn(), vi.fn()];
    render(
      <JourneyActionDialog
        request={{ kind: "delete", node, file }}
        client={client}
        domain={DOMAIN}
        onClose={onClose}
        onComplete={onComplete}
      />,
    );
    await waitFor(() => expect(button("Delete")).toBeEnabled());
    await ripe();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(onComplete).toHaveBeenCalledTimes(told);
  });
});

describe("something new where the drive has an inbox", () => {
  it("says that it waits and for which place, and creates it there", async () => {
    const { onComplete, onClose } = open();
    expect(await screen.findByText("It waits in the inbox, meant for Notes.")).toBeDefined();
    type("Idea");
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(actions.createDriveFile).toHaveBeenCalledWith(client, DOMAIN, "notes", "Idea", {
      now: false,
    });
    expect(onComplete).toHaveBeenCalledWith({ kind: "created", item: made("Idea.md") });
  });

  it("puts this one there now when that is chosen, once it has a name", async () => {
    const { onClose } = open();
    const now = await screen.findByRole("button", { name: "Put it there now" });
    expect((now as HTMLButtonElement).disabled).toBe(true);
    type("Idea");
    fireEvent.click(now);
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(actions.createDriveFile).toHaveBeenCalledWith(client, DOMAIN, "notes", "Idea", {
      now: true,
    });
  });

  it("offers no way around the inbox where there is no place to put it", async () => {
    const none = { folder, meantFor: null, waits: true };
    vi.mocked(actions.destinationOf).mockResolvedValue(none);
    open();
    expect(await screen.findByText("It waits in the inbox, without a place yet.")).toBeDefined();
    expect(button("Put it there now")).toBeNull();
  });

  it("is as it always was in a drive without one", async () => {
    vi.mocked(actions.destinationOf).mockResolvedValue({ folder, meantFor: null, waits: false });
    open();
    await waitFor(() => expect(actions.destinationOf).toHaveBeenCalled());
    expect(screen.queryByText(/inbox/)).toBeNull();
    expect(button("Put it there now")).toBeNull();
  });

  it("adds the files picked, and says of each that was not added why", async () => {
    vi.mocked(actions.addDriveFiles).mockResolvedValue({
      items: [made("a.md")],
      refused: [{ name: "b.md", why: "“b.md” already waits in the inbox." }],
    });
    const { onComplete, onClose } = open("add-files");
    const add = screen.getByRole("button", { name: "Add" }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    const files = [new File(["a"], "a.md"), new File(["b"], "b.md")];
    fireEvent.change(screen.getByLabelText(/^Files/), { target: { files } });
    expect(await screen.findByRole("button", { name: "Put them there now" })).toBeDefined();
    fireEvent.click(add);
    expect(await screen.findByText(/b\.md: “b\.md” already waits/)).toBeDefined();
    expect(actions.addDriveFiles).toHaveBeenCalledWith(
      client,
      DOMAIN,
      "notes",
      files,
      { now: false },
      expect.any(Function),
    );
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("an address added where a place is in several drives (E07-REQ-16)", () => {
  const TEAM = { server: "https://hq.example", domain: "team" };
  const PLACE = "obsidian://open?vault=a";
  /** The person's drives as keeper knows them: `tgdrive` alone takes a program's address. */
  const kept = {
    call: vi.fn(async (_: string, { target }: { target: { domain: string } }) => ({
      domains: [
        {
          name: target.domain,
          ...(target.domain === DOMAIN.domain ? { programLocators: true } : {}),
        },
      ],
    })),
  } as unknown as CoreClient;

  it("goes by the drive that is picked, and keeps what was typed", async () => {
    const request: JourneyActionRequest = {
      kind: "add-page",
      parentId: "notes",
      parentTitle: "Notes",
      address: "obsidian://open?vault=a b",
      places: [
        { drive: DOMAIN, id: "notes" },
        { drive: TEAM, id: "team-notes" },
      ] as unknown as NonNullable<JourneyActionRequest["places"]>,
    };
    render(
      <JourneyActionDialog
        request={request}
        client={kept}
        domain={DOMAIN}
        onClose={vi.fn()}
        onComplete={vi.fn()}
      />,
    );
    expect(await screen.findByRole("heading", { name: "Add an address to Notes" })).toBeDefined();
    const address = screen.getByLabelText("Address") as HTMLInputElement;
    expect(address.value).toBe("obsidian://open?vault=a%20b");
    fireEvent.change(address, { target: { value: PLACE } });
    fireEvent.click(screen.getByRole("radio", { name: /team/ }));
    expect(await screen.findByText("This drive takes web addresses alone.")).toBeDefined();
    // What it will not keep is not said to be kept.
    fireEvent.change(address, { target: { value: `${PLACE} b` } });
    expect(screen.queryByText(/keeper will keep/)).toBeNull();
    fireEvent.change(address, { target: { value: PLACE } });
    expect(screen.getByRole("heading", { name: "Add a web page to Notes" })).toBeDefined();
    expect(address.value).toBe(PLACE);
    fireEvent.click(screen.getByRole("radio", { name: /tgdrive/ }));
    expect(
      await screen.findByText("This opens in the program for obsidian addresses."),
    ).toBeDefined();
  });

  it("uses path-based picker and upload when desktop filesShell provides them (C4-REQ-02, C4-REQ-04)", async () => {
    vi.mocked(inboxDropActions.resolveInboxDestination).mockResolvedValue({
      folder: { entryId: "e-new", drive: "main", path: "inbox/new" },
      meantFor: "notes",
      waits: true,
    });
    vi.mocked(inboxDropActions.finalizeUploadedPaths).mockResolvedValue({
      items: [made("big-50mb.bin")],
      refused: [{ name: "inbox/new/bad-link", why: "It is a link." }],
    });
    const pickSources = vi.fn(async () => ["/tmp/big-50mb.bin", "/tmp/bad-link"]);
    const uploadPlan = vi.fn(async () => ({
      domain: DOMAIN.domain,
      drive: "main",
      folder: "inbox/new",
      items: [],
      files: 1,
      folders: 0,
      bytes: 50 * 1024 * 1024,
      collisions: 0,
      refused: 1,
      refusal: null,
      summary: "1 file, 52.4 MB, into “new”.",
      question: null,
      choices: [],
    }));
    const uploadRun = vi.fn(async () => ({
      outcomes: [],
      folders: [],
      sent: 1,
      waiting: 0,
      unconfirmed: 0,
      refused: 1,
      skipped: 0,
      cancelled: false,
      summary: "1 file sent, 1 not sent.",
    }));
    const onComplete = vi.fn();
    const onClose = vi.fn();
    render(
      <JourneyActionDialog
        request={{ kind: "add-files", parentId: "notes", parentTitle: "Notes" }}
        client={client}
        domain={DOMAIN}
        filesShell={{
          rename: vi.fn(),
          deletePlan: vi.fn(),
          delete: vi.fn(),
          pickSources,
          uploadPlan,
          uploadRun,
        }}
        onClose={onClose}
        onComplete={onComplete}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Choose folder…" }));
    expect(await screen.findByText("2 items selected")).toBeDefined();
    expect(pickSources).toHaveBeenCalledWith(true);

    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByText(/inbox\/new\/bad-link: It is a link\./)).toBeDefined();
    expect(uploadPlan).toHaveBeenCalledWith(DOMAIN.domain, "main", "inbox/new", [
      "/tmp/big-50mb.bin",
      "/tmp/bad-link",
    ]);
    expect(uploadRun).toHaveBeenCalledTimes(1);
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("says that a stop did not arrive, and lets it be pressed again", async () => {
    vi.mocked(inboxDropActions.resolveInboxDestination).mockResolvedValue({
      folder: { entryId: "e-new", drive: "main", path: "inbox/new" },
      meantFor: "notes",
      waits: true,
    });
    render(
      <JourneyActionDialog
        request={{ kind: "add-files", parentId: "notes", parentTitle: "Notes" }}
        client={client}
        domain={DOMAIN}
        filesShell={{
          rename: vi.fn(),
          deletePlan: vi.fn(),
          delete: vi.fn(),
          pickSources: async () => ["/tmp/a.txt", "/tmp/b.txt"],
          uploadPlan: async () => ({ refusal: null }) as never,
          uploadRun: () => new Promise(() => {}),
          uploadCancel: () => Promise.reject(new Error("no")),
        }}
        onClose={vi.fn()}
        onComplete={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Choose folder…" }));
    await screen.findByText("2 items selected");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    const stop = await screen.findByRole("button", { name: "Stop after this file" });
    // The run has its number once the upload began.
    await act(async () => {});
    fireEvent.click(stop);
    expect(await screen.findByText(/^The stop did not arrive/)).toBeDefined();
    expect((stop as HTMLButtonElement).disabled).toBe(false);
  });

  it.each(["while keeper looks at them", "while they go"])("can be stopped %s", async (when) => {
    const planning = when.includes("looks");
    vi.mocked(inboxDropActions.resolveInboxDestination).mockResolvedValue({
      folder: { entryId: "e-new", drive: "main", path: "inbox/new" },
      meantFor: "notes",
      waits: true,
    });
    vi.mocked(inboxDropActions.finalizeUploadedPaths).mockResolvedValue({
      items: [made("a.txt")],
      refused: [{ name: "inbox/new/b.txt", why: "Not sent: the upload was cancelled." }],
    });
    let go: () => void = () => {};
    const held = new Promise<void>((done) => {
      go = done;
    });
    const uploadPlan = vi.fn(async () => {
      if (planning) await held;
      return { refusal: null } as never;
    });
    const uploadRun = vi.fn(async () => {
      await held;
      return { summary: "1 file sent, 1 not sent. The upload was cancelled." } as never;
    });
    const uploadCancel = vi.fn(async () => {});
    const onClose = vi.fn();
    render(
      <JourneyActionDialog
        request={{ kind: "add-files", parentId: "notes", parentTitle: "Notes" }}
        client={client}
        domain={DOMAIN}
        filesShell={{
          rename: vi.fn(),
          deletePlan: vi.fn(),
          delete: vi.fn(),
          pickSources: async () => ["/tmp/a.txt", "/tmp/b.txt"],
          uploadPlan,
          uploadRun,
          uploadCancel,
        }}
        onClose={onClose}
        onComplete={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Choose folder…" }));
    await screen.findByText("2 items selected");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() => expect(planning ? uploadPlan : uploadRun).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole("button", { name: "Stop after this file" }));
    go();
    if (planning) {
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      expect(uploadRun).not.toHaveBeenCalled();
      return;
    }
    expect(uploadCancel).toHaveBeenCalledTimes(1);
    expect(await screen.findByText(/^1 file sent, 1 not sent\./)).toBeDefined();
    expect(screen.getByText(/b\.txt: Not sent/)).toBeDefined();
    expect(onClose).not.toHaveBeenCalled();
  });
});
