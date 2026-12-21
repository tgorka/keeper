import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import RiverView, { journeyRowKey } from "@/components/graph-journey/river-view";
import { NotesPane } from "@/components/notes/notes-pane";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { Target } from "@/lib/context-view/paired-view";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphFindInput, GraphRiverInput } from "@/lib/core/gen/operations";
import type { NoteRowVm } from "@/lib/ipc/client";
import {
  documentKey,
  editBuffer,
  openNoteDocument,
  resetNotesEditorStoreForTest,
} from "@/lib/stores/notes-editor";
import { findNodes, RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import type { ViewPairing, ViewPort } from "./share-selection";

const refs = [1, 2, 3, 4].map((i) => ({
  entry_id: String(i).padStart(26, "0"),
  revision: String(i + 10),
}));

function host(surface: Target["surface"], keys: string[]) {
  const onPort = vi.fn<ViewPairing["onPort"]>();
  const pairing: ViewPairing = {
    target: {
      pair: crypto.randomUUID(),
      window: crypto.randomUUID(),
      device: crypto.randomUUID(),
      surface,
    },
    domainLabel: "Sample domain",
    recipient: "Sample reader",
    deviceLabel: "Sample desktop",
    expires_at_ms: Date.now() + 60_000,
    refs: new Map(keys.map((key, i) => [key, refs[i]])),
    onPort,
  };
  return pairing;
}
function read(port: ViewPort) {
  const snapshot = port.read(null);
  if (snapshot.status !== "ready") throw new Error(snapshot.status);
  return snapshot;
}

async function compare(pairing: ViewPairing, names: string[]) {
  const ui = within(screen.getByRole("region", { name: /selection sharing/ }));
  await ui.findByRole("checkbox", { name: names[0] });
  const check = (name: string) => fireEvent.click(ui.getByRole("checkbox", { name }));
  expect(ui.getAllByRole("checkbox")).toHaveLength(4);
  check(names[0]);
  check(names[1]);
  check("Allow highlighting");
  fireEvent.click(ui.getByRole("button", { name: "Share selection" }));
  const port = vi.mocked(pairing.onPort).mock.lastCall?.[0];
  if (!port) throw new Error("Missing paired view");
  const before = read(port);
  expect(before.items).toStrictEqual(refs.slice(0, 2));
  const intent = {
    revision: before.revision,
    request_id: crypto.randomUUID(),
    entry_id: refs[1].entry_id,
    expires_at_ms: Date.now() + 10_000,
  };
  act(() => {
    expect(port.present(pairing.target, intent).status).toBe("highlighted");
  });
  expect(ui.getByText(`Highlighted ${names[1]}`)).toBeVisible();
  check(names[1]);
  check(names[2]);
  expect(port.read(before.revision)).toStrictEqual({ status: "stale" });
  expect(port.present(pairing.target, intent)).toStrictEqual({ status: "stale" });
  expect(ui.queryByText(/Highlighted/)).toBeNull();
  expect(read(port).items).toStrictEqual([refs[0], refs[2]]);
  return port;
}

afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  resetNotesEditorStoreForTest();
});

it("binds Journey only to visible entries in the addressed drive", async () => {
  resetCoreClientForTest({
    async call(operation: string, input: unknown) {
      if (operation === "app.domains") return { domains: [RIVER_DOMAIN] };
      if (operation === "graph.find") return findNodes(input as GraphFindInput);
      if (operation === "graph.river") return riverFrame(input as GraphRiverInput);
      throw new Error(operation);
    },
    watch: () => ({ started: Promise.resolve(), stop: () => {} }),
  } as unknown as CoreClient);
  const keys = [RIVER_IDS.harborWalk, RIVER_IDS.winterLight, "f-2026-2"].map((id) =>
    journeyRowKey(RIVER_DOMAIN, id),
  );
  keys.push(journeyRowKey({ ...RIVER_DOMAIN, domain: "other" }, "f-2026-3"));
  const pairing = host("journey", keys);
  const { unmount } = render(
    <RiverView detached focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.y2026 }} pairing={pairing} />,
  );
  await screen.findByRole("link", { name: /Harbor walk/ });
  expect(screen.getByRole("link", { name: /Jetty repairs/ })).toBeVisible();
  const port = await compare(pairing, ["Harbor walk", "Winter light", "Pilot station"]);
  expect(screen.getByRole("link", { name: /Winter light/ })).not.toHaveAttribute("aria-current");
  unmount();
  expect(port.read(null)).toStrictEqual({ status: "closed" });
});

const notes: NoteRowVm[] = ["Lake", "Marsh", "Pond", "Local"].map((title, index) => ({
  title,
  id: String(index),
  vaultId: "sample",
  path: `${title}.md`,
  snippet: "Private preview",
  hit: null,
  tags: [],
  updatedMs: 1,
  pinned: false,
  archived: false,
  unread: false,
  conflict: false,
  origin: "",
  predicates: [],
  unresolvedTarget: "",
  headRev: "local",
  order: { source: "default", value: 0 },
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  notesVaults: async () => [
    {
      id: "sample",
      profileId: "profile",
      name: "Sample",
      subfolder: "notes",
      spacesSubfolder: "spaces",
      root: "",
      indexed: true,
      noteCount: 4,
      unreadCount: 0,
      captureTemplate: null,
      journalTemplate: null,
    },
  ],
  notesVaultActive: async () => "sample",
  notesHideServiceFilesGet: async () => true,
  notesIncludePrivateGet: async () => false,
  tagsVocabulary: async () => ({ entries: [] }),
  notesSubscribeSearch: async () => "search",
  notesList: async () => ({
    rows: notes,
    total: 4,
    matched: 4,
    offset: 0,
    hidden: 0,
    private: 0,
    notice: null,
  }),
  notesSpaces: async () => ({ rows: [], vaults: [] }),
  notesSubscribeChanges: async () => "changes",
  notesUnsubscribeChanges: async () => {},
}));

it("scopes Notes to its vault and removes a pin as soon as its buffer becomes dirty", async () => {
  const keys = notes.map((row) => documentKey(row.id === "3" ? "other" : "sample", row.id));
  const pairing = host("notes", keys);
  render(
    <TooltipProvider>
      <NotesPane pairing={pairing} />
    </TooltipProvider>,
  );
  const port = await compare(pairing, ["Lake", "Marsh", "Pond"]);
  const current = read(port);
  act(() => {
    openNoteDocument("sample", "0");
    editBuffer("sample", "0", "An unsaved paragraph");
  });
  expect(port.read(current.revision)).toStrictEqual({ status: "stale" });
  expect(read(port).items).toStrictEqual([refs[2]]);
  expect(screen.queryByRole("checkbox", { name: "Lake" })).toBeNull();
});
