/**
 * What the dialog says and offers where something new waits in the drive's inbox (graph-modules E04):
 * the place it is meant for, `Put it there now`, and files added from the map. What each does on the
 * drive is `drive-actions.test.ts`'s.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import * as actions from "./drive-actions";
import { JourneyActionDialog, type JourneyActionRequest } from "./journey-action-dialog";

vi.mock("./drive-actions", async (original) => ({
  ...(await original<typeof actions>()),
  destinationOf: vi.fn(),
  createDriveFile: vi.fn(),
  addDriveFiles: vi.fn(),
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
    expect(actions.addDriveFiles).toHaveBeenCalledWith(client, DOMAIN, "notes", files, {
      now: false,
    });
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
});
