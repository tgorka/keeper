/** A page opens as a page from every door (K3-REQ-04), and says one sentence where it cannot. */
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MayChange } from "@/components/graph-journey/may-change";
import { type CoreClient, coreClient, resetCoreClientForTest } from "@/lib/core";
import { openPageSession } from "@/lib/keeperbook/session";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { band, page, pid, words } from "@/lib/keeperbook/session/page-fixture";
import { viewerComponentFor } from "@/lib/viewers";
import type { ViewerFile } from "@/lib/viewers/types";
import { NO_DRIVE_SENTENCE } from "./page-viewer";

const shell = vi.hoisted(() => ({
  drive: null as unknown,
  driveOf: null as null | { domain: string; drive: string },
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const reads = () => (shell.drive as FakeDrive).reads;
  return {
    ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
    filesReadonlyGet: (domain: string, id: string) => reads().get(domain, id),
    filesReadonlyText: (domain: string, id: string) => reads().text(domain, id),
    filesDriveOf: async () => shell.driveOf,
  };
});

// jsdom has no disk to keep a journal on.
vi.mock("@/lib/keeperbook/session/journal-store", async (importOriginal) => {
  const { MemoryDisk } = await import("@/lib/keeperbook/session/memory-store");
  const disk = new MemoryDisk();
  return { ...(await importOriginal<object>()), journalStore: () => disk };
});

const FOLDER = "wiki/notebooks/Work";
const NAME = "One.page.html";
let drive: FakeDrive;

const fileOf = (more: Partial<ViewerFile>): ViewerFile => ({
  name: NAME,
  kind: "file",
  relativePath: "",
  profileId: null,
  absolutePath: null,
  sizeLabel: null,
  openWith: null,
  writeCaveat: null,
  writeCaveatShort: null,
  writeRefusal: null,
  ...more,
});
const show = (file: ViewerFile, mayChange = true) => {
  const { Component, entry } = viewerComponentFor(file);
  expect(entry.viewer).toBe("keeperbook-page");
  return render(
    <MayChange value={mayChange}>
      <Component file={file} entry={entry} />
    </MayChange>,
  );
};

beforeEach(() => {
  drive = new FakeDrive();
  shell.drive = drive;
  shell.driveOf = null;
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  drive.file("p1", `${FOLDER}/${NAME}`, page([band("b1", words("t1", "Words on it"))], "One"));
  const { client } = drive;
  const call = client.call as (id: string, input: unknown) => Promise<unknown>;
  resetCoreClientForTest({
    ...client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as unknown as CoreClient);
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
});

it("by its entry, as Files and the map have it", async () => {
  show(fileOf({ drive: { domain: "alpha", entryId: "p1" } }));
  expect(await screen.findByText(/Words on it/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Rename page, One" })).toBeInTheDocument();
});

it("by its folder on this device, as a panel and a link have it", async () => {
  shell.driveOf = { domain: "alpha", drive: "main" };
  show(fileOf({ profileId: "files-1a", relativePath: `${FOLDER}/${NAME}` }));
  expect(await screen.findByText(/Words on it/)).toBeInTheDocument();
});

describe("with work this device has not sent", () => {
  const FILE = { drive: { domain: "alpha", entryId: "p1" } };
  /** Written on in Keeperbook without a connection, and left. */
  const written = async () => {
    const session = await openPageSession({
      client: coreClient(),
      reads: drive.reads,
      target: TARGET,
      entryId: "p1",
    });
    drive.offline = true;
    session.model.apply({ kind: "text", id: pid("t1"), html: "Words written offline" });
    await session.flush();
    await session.close();
  };

  it("is shown on a map that is only read, with no way to make another page of it", async () => {
    await written();
    show(fileOf(FILE), false);
    // Without a connection the page waits a moment for the drive first.
    const words = await screen.findByText(/Words written offline/, {}, { timeout: 8_000 });
    expect(words).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rename page, One" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Save a copy" })).toBeNull();
    expect(screen.queryByText(/You can no longer edit/)).toBeNull();
  });

  it("offers the copy where the right to write is gone, as in Files", async () => {
    await written();
    show(fileOf({ ...FILE, writeRefusal: "Read only." }));
    expect(
      await screen.findByRole("button", { name: "Save a copy" }, { timeout: 8_000 }),
    ).toBeInTheDocument();
  });
});

it("an older version is shown and joins nothing", async () => {
  show(fileOf({ drive: { domain: "alpha", entryId: "p1", contentId: "sha256:old" } }));
  expect(await screen.findByText(/Words on it/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Rename page, One" })).toBeDisabled();
  // The viewer around it has the way out.
  expect(screen.queryByRole("button", { name: "Shelf" })).toBeNull();
  expect(drive.count("files.live_join")).toBe(0);
});

it("says so where the file lies in no drive, and where the device holds none", async () => {
  show(fileOf({ profileId: "p", relativePath: NAME }));
  expect(await screen.findByText(NO_DRIVE_SENTENCE)).toBeInTheDocument();
  cleanup();
  drive.held = false;
  // Another entry: the one of the tests above may still be open for its last moment.
  show(fileOf({ drive: { domain: "alpha", entryId: "p2" } }));
  expect(await screen.findByText("This device holds no such drive.")).toBeInTheDocument();
});
