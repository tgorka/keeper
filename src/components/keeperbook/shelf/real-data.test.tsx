/** The shelf over its real data and the session's fake drive (K3-REQ-01, K3-REQ-02, K3-REQ-03). */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { parsePage } from "@/lib/keeperbook/format";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { MemoryDisk, MemoryLocks } from "@/lib/keeperbook/session/memory-store";
import { createShelf } from "@/lib/keeperbook/session/shelf-data";
import type { PageEntry } from "@/lib/keeperbook/shelf";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import { KeeperbookShelf } from "./index";
import { pageText } from "./test/fake-shelf";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

let drive: FakeDrive;

beforeEach(() => {
  URL.createObjectURL = vi.fn(() => "blob:thumbnail");
  URL.revokeObjectURL = vi.fn();
  drive = new FakeDrive();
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
    principal: () => "me",
    reads: drive.reads,
    roots: async () => [{ domain: TARGET.domain, drive: "main", writable: true }],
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
