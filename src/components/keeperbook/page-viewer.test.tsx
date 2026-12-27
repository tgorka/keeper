/** A page opens as a page from every door (K3-REQ-04), and says one sentence where it cannot. */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";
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
const show = (file: ViewerFile) => {
  const { Component, entry } = viewerComponentFor(file);
  expect(entry.viewer).toBe("keeperbook-page");
  render(<Component file={file} entry={entry} />);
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

it("an older version is shown and joins nothing", async () => {
  show(fileOf({ drive: { domain: "alpha", entryId: "p1", contentId: "sha256:old" } }));
  expect(await screen.findByText(/Words on it/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Rename page, One" })).toBeDisabled();
  // The viewer around it has the way out.
  expect(screen.queryByRole("button", { name: "Shelf" })).toBeNull();
  // Nothing is made of it, or beside it.
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  expect(await screen.findByRole("button", { name: "Page contents" })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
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
