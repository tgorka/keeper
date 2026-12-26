/** The shelf over its real data and the session's fake drive (K3-REQ-01, K3-REQ-02, K3-REQ-03). */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { domainsMoved } from "@/lib/domains-moved";
import { parsePage } from "@/lib/keeperbook/format";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { MemoryDisk, MemoryLocks } from "@/lib/keeperbook/session/memory-store";
import { createShelf, type DriveRoot } from "@/lib/keeperbook/session/shelf-data";
import type { PageEntry } from "@/lib/keeperbook/shelf";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import { KeeperbookShelf } from "./index";
import { pageText } from "./test/fake-shelf";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

let drive: FakeDrive;
let principal: string | null;
let roots: DriveRoot[];

beforeEach(() => {
  URL.createObjectURL = vi.fn(() => "blob:thumbnail");
  URL.revokeObjectURL = vi.fn();
  drive = new FakeDrive();
  principal = "me";
  roots = [{ domain: TARGET.domain, drive: "main", writable: true }];
  for (const folder of ["wiki", "wiki/deep", "wiki/notebooks", "wiki/notebooks/Work"]) {
    drive.folders.add(folder);
  }
  const written = pageText("ruled", [
    {
      type: "stroke",
      kind: "pen",
      id: "s1",
      rev: 1,
      ink: "blue",
      width: 2.4,
      band: "b1",
      x: 100,
      y: 4,
      points: [0, 0, 120, 80],
      pressure: null,
    },
  ]);
  drive.file("a", "wiki/notebooks/Work/Tuesday.page.html", written);
  drive.file("n", "wiki/deep/Route.md", "# Route\n\nBy the mill");
});

function realShelf() {
  const call = drive.client.call.bind(drive.client) as (
    id: string,
    input: unknown,
  ) => Promise<unknown>;
  const client = {
    ...drive.client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as typeof drive.client;
  return createShelf(client, {
    store: new MemoryDisk(),
    locks: new MemoryLocks(),
    principal: () => principal,
    reads: drive.reads,
    roots: async () => roots,
    memory: null,
  });
}

it("lists a page and a note, reads the page's text for its picture, and reads the note", async () => {
  const seen: string[] = [];
  const draw: DrawThumbnail = async ({ text }) => {
    seen.push((await text()) ?? "");
    return { image: new Blob(["x"]), template: "ruled", whole: true };
  };
  render(<KeeperbookShelf shelf={realShelf()} onOpenPage={vi.fn()} onLeave={null} draw={draw} />);
  await screen.findByRole("button", { name: /^Tuesday/ });
  await waitFor(() => expect(seen).toHaveLength(1));
  expect(parsePage(seen[0]).elements.has("s1")).toBe(true);
  fireEvent.click(await screen.findByRole("button", { name: /^Route/ }));
  expect(await screen.findByText("By the mill")).toBeInTheDocument();
});

it("fills by itself when a domain is bound after it was opened, and empties when nobody is signed in", async () => {
  const draw: DrawThumbnail = async () => null;
  roots = [];
  render(<KeeperbookShelf shelf={realShelf()} onOpenPage={vi.fn()} onLeave={null} draw={draw} />);
  await waitFor(() => expect(screen.queryByRole("button", { name: /^Tuesday/ })).toBeNull());
  roots = [{ domain: TARGET.domain, drive: "main", writable: true }];
  act(() => domainsMoved());
  await screen.findByRole("button", { name: /^Tuesday/ });
  principal = null;
  act(() => domainsMoved());
  await waitFor(() => expect(screen.queryByRole("button", { name: /^Tuesday/ })).toBeNull());
});

it("has a new page open while the network is gone, and shows it among the others", async () => {
  const onOpenPage = vi.fn<(page: PageEntry) => void>();
  const shelf = realShelf();
  const draw: DrawThumbnail = async () => null;
  render(<KeeperbookShelf shelf={shelf} onOpenPage={onOpenPage} onLeave={null} draw={draw} />);
  await screen.findByRole("button", { name: /^Tuesday/ });
  drive.offline = true;
  fireEvent.click(screen.getByRole("button", { name: "New page" }));
  await waitFor(() => expect(onOpenPage).toHaveBeenCalledTimes(1));
  expect(onOpenPage.mock.calls[0][0]).toMatchObject({ title: "Untitled 1" });
  expect(
    await screen.findByRole("button", { name: /Untitled 1 My|Untitled 1 Work/ }),
  ).toBeInTheDocument();
  expect([...drive.files.values()].map((file) => file.id)).toEqual(["a", "n"]);
});

it("names no private note, and says how many it leaves out", async () => {
  drive.graph = true;
  drive.file("d", "wiki/deep/Diary.md", "# Diary");
  drive.tags.set("d", ["private/health"]);
  drive.tags.set("n", ["walk"]);
  const draw = async () => null;
  render(<KeeperbookShelf shelf={realShelf()} onOpenPage={() => {}} onLeave={null} draw={draw} />);
  expect(await screen.findByText("Route")).toBeInTheDocument();
  expect(screen.queryByText("Diary")).toBeNull();
  expect(screen.getByText("1 private")).toBeInTheDocument();
});
