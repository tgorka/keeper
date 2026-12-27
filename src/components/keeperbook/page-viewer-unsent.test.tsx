/** A page with work this device has not sent, opened where it is only shown and where it is only read. */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, coreClient, resetCoreClientForTest } from "@/lib/core";
import { openPageSession } from "@/lib/keeperbook/session";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { band, page, pid, words } from "@/lib/keeperbook/session/page-fixture";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { viewerComponentFor } from "@/lib/viewers";
import { MayChange } from "@/lib/viewers/may-change";
import type { ViewerFile } from "@/lib/viewers/types";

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
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  accountStore.getState().setSubscribedVm({
    ...NO_ACCOUNT,
    configured: false,
    state: "none",
    revision: 1,
  });
  hqHolderStore.getState().setHolder({
    kind: "person",
    server: TARGET.server,
    actorId: "me",
    clientId: "c1",
  });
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
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
});

describe("with work this device has not sent", () => {
  /** Written on in Keeperbook without a connection, and left. */
  const written = async (entryId: string) => {
    // Each test has a page of its own: one that was left lingers a while, with that test's drive.
    const text = page([band("b1", words("t1", "Words on it"))], "One");
    drive.file(entryId, `${FOLDER}/${entryId}.page.html`, text);
    const session = await openPageSession({
      client: coreClient(),
      reads: drive.reads,
      target: TARGET,
      entryId,
    });
    drive.offline = true;
    session.model.apply({ kind: "text", id: pid("t1"), html: "Words written offline" });
    await session.flush();
    await session.close();
    return { drive: { domain: "alpha", entryId } };
  };

  /** The same, and the page was deleted meanwhile. */
  const gone = async (entryId: string) => {
    const file = await written(entryId);
    drive.offline = false;
    drive.files.delete(entryId);
    return file;
  };

  it("is shown on a map that is only read, with no way to make another page of it", async () => {
    show(fileOf(await written("p2")), false);
    // Without a connection the page waits a moment for the drive first.
    await waitFor(() => expect(document.body).toHaveTextContent("Words written offline"), {
      timeout: 8_000,
    });
    expect(screen.getByRole("button", { name: "Rename page, One" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Save a copy" })).toBeNull();
    expect(screen.queryByText(/You can no longer edit/)).toBeNull();
  });

  it("says that the page was deleted where it is only shown, and offers nothing", async () => {
    show(fileOf(await gone("p4")), false);
    expect(
      await screen.findByText(/^This page was deleted\./, {}, { timeout: 8_000 }),
    ).toBeVisible();
    expect(screen.queryByRole("button", { name: "Save a copy" })).toBeNull();
  });

  it("offers the copy where the right to write is gone, as in Files", async () => {
    show(fileOf({ ...(await written("p3")), writeRefusal: "Read only." }));
    expect(
      await screen.findByRole("button", { name: "Save a copy" }, { timeout: 8_000 }),
    ).toBeInTheDocument();
  });
});
