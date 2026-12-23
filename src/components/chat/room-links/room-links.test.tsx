/**
 * Under the open room's head (Companion E05 S7, E05-REQ-06): the sessions that list the room, each
 * leading to its stone, whatever the companion does; adding and taking out in keeper's main window
 * alone.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock("@/lib/links/open-link", () => ({ openKeeperLink: vi.fn(async () => true) }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesReadonlyGet: vi.fn(),
  filesReadonlyList: vi.fn(async () => ({ queued: null })),
  filesReadonlyRoots: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRoles: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  journeyOpenWindow: vi.fn(async () => "opened"),
}));
vi.mock("@/lib/ipc/messenger/addresses", () => ({ roomsAt: vi.fn() }));
vi.mock("@/lib/ipc/messenger/session-links", () => ({ sessionLinksEdit: vi.fn() }));

import { toast } from "sonner";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  filesReadonlyGet,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRoles,
  journeyOpenWindow,
  type ReadOnlyRootVm,
} from "@/lib/ipc/client";
import { roomsAt } from "@/lib/ipc/messenger/addresses";
import { sessionLinksEdit } from "@/lib/ipc/messenger/session-links";
import { openKeeperLink } from "@/lib/links/open-link";
import { resetSessionLinksForTest } from "@/lib/people/sessions";
import { roomsAtFake } from "../../../../dev/messenger/addresses";
import {
  editFake,
  type FakeDocument,
  sessionDrives,
  sessionReadme,
} from "../../../../dev/messenger/session-links";
import { RoomLinks } from "./room-links";

const PIER = "matrix:roomid/pier:h";
const stone = (folder: string) =>
  `keeper://view/journey?focus=${encodeURIComponent(`keeper://d/harbor/node/${encodeURIComponent(`n:harbor:60-sessions/${folder}`)}`)}`;

function drives(...documents: FakeDocument[]) {
  const fake = sessionDrives(documents);
  resetCoreClientForTest({ call: fake.call } as unknown as CoreClient);
  vi.mocked(filesReadonlyGet).mockImplementation(fake.get);
  vi.mocked(filesReadonlyText).mockImplementation(fake.text);
  vi.mocked(filesReadonlyRoots).mockResolvedValue(
    [...new Set(documents.map(({ domain }) => domain))].map((domain) => ({
      domain,
      drive: domain,
      write: { writable: true, reason: null },
    })) as ReadOnlyRootVm[],
  );
  return fake;
}
const inWindow = (label: string) =>
  vi.stubGlobal("__TAURI_INTERNALS__", { metadata: { currentWindow: { label } } });
const show = async () => {
  render(<RoomLinks accountId="acct" roomId="!pier:h" />);
  await act(async () => {});
};
const row = () => screen.findByRole("region", { name: "Sessions of this room" });

beforeEach(() => {
  resetSessionLinksForTest();
  vi.mocked(journeyOpenWindow).mockClear();
  vi.mocked(openKeeperLink).mockClear();
  vi.mocked(filesReadonlyRoots).mockClear();
  vi.mocked(filesRoles).mockClear().mockResolvedValue({ sessions: "60-sessions" });
  vi.mocked(toast.error).mockClear();
  vi.mocked(roomsAt).mockImplementation(async (addresses) => roomsAtFake([], addresses));
  vi.mocked(sessionLinksEdit)
    .mockClear()
    .mockImplementation(async (...edit) => editFake(...edit));
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  resetCoreClientForTest();
});

describe("the open room's sessions", () => {
  const two = () =>
    drives(
      sessionReadme("harbor", "archive/2026/2026-12-21-was", { rooms: [PIER] }),
      sessionReadme("harbor", "active/2026-12-20-harbor", { rooms: [PIER] }, { title: "Harbor" }),
      sessionReadme("harbor", "active/2026-12-22-other", { rooms: ["matrix:roomid/x:h"] }),
    );

  it("names both, the active one first, and leads to its stone on the map", async () => {
    const fake = two();
    await show();
    const links = within(await row()).getAllByRole("listitem");
    expect(links.map((one) => one.textContent)).toEqual([
      "Harborharbor",
      "2026-12-21-washarbor, archived",
    ]);
    const open = within(links[0]).getByRole("button", { name: /^Harbor/ });
    // What a README calls itself never stands without the folder's own name.
    expect(open).toHaveAttribute("title", "Harbor — harbor, 2026-12-20-harbor");
    fireEvent.click(open);
    expect(openKeeperLink).toHaveBeenCalledWith(stone("active/2026-12-20-harbor"));
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    const { violations } = await axe.run(await row());
    expect(violations.map(({ id }) => id)).toEqual([]);
    // Off is off: nothing of the companion's was asked for.
    expect(fake.calls.some(({ operation }) => operation.startsWith("companion."))).toBe(false);
  });

  it("opens the stone in a window of the map from the messages window, which writes nothing", async () => {
    const fake = two();
    inWindow("messages");
    await show();
    const links = within(await row()).getAllByRole("listitem");
    const buttons = within(await row()).getAllByRole("button");
    expect(buttons).toHaveLength(links.length);
    fireEvent.click(buttons[0]);
    expect(journeyOpenWindow).toHaveBeenCalledWith(
      stone("active/2026-12-20-harbor"),
      "Harbor",
      "river",
    );
    expect(openKeeperLink).not.toHaveBeenCalled();
    expect(filesReadonlyRoots).not.toHaveBeenCalled();
    expect(filesRoles).not.toHaveBeenCalled();
    // What this window may ask of keeper.
    const asked = new Set(fake.calls.map(({ operation }) => operation));
    expect([...asked].sort()).toEqual(["app.domains", "files.ls", "graph.cypher"]);
  });

  it("is nothing where no drive keeps sessions", async () => {
    drives({ domain: "harbor", path: "10-notes/a.md" });
    vi.mocked(filesRoles).mockResolvedValue({});
    await show();
    expect(screen.queryByRole("region")).toBeNull();
  });

  it("says that a drive was not read, never that there is no session", async () => {
    const fake = two();
    fake.away.add("harbor");
    inWindow("messages");
    await show();
    expect(await row()).toHaveTextContent("keeper could not read every session of harbor.");
  });

  it("shows a few, and the rest when asked", async () => {
    drives(
      ...["a", "b", "c", "d", "e"].map((name) =>
        sessionReadme("harbor", `active/2026-12-20-${name}`, { rooms: [PIER] }),
      ),
    );
    await show();
    expect(within(await row()).getAllByRole("listitem")).toHaveLength(3);
    fireEvent.click(screen.getByRole("button", { name: "2 more" }));
    expect(within(await row()).getAllByRole("listitem")).toHaveLength(5);
  });
});

describe("in keeper's main window", () => {
  const README = "60-sessions/active/2026-12-20-harbor/README.md";
  const harbor = (rooms: string[]) =>
    drives(
      sessionReadme("harbor", "active/2026-12-20-harbor", { rooms }),
      sessionReadme("harbor", "active/2026-12-24-listed", { rooms: [PIER] }),
    );

  it("adds the room to the session the person picks", async () => {
    const fake = harbor([]);
    await show();
    fireEvent.click(await screen.findByRole("button", { name: "Add to a session" }));
    // One that lists the room already is not offered again.
    const listed = await screen.findByRole("option", { name: /2026-12-24-listed/ });
    expect(listed).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(screen.getByRole("option", { name: "2026-12-20-harbor" }));
    await waitFor(() =>
      expect(within(screen.getByRole("list")).getAllByRole("listitem")).toHaveLength(2),
    );
    expect(fake.at(README)).toContain(`rooms: ["${PIER}"]`);
    expect(screen.queryByRole("option")).toBeNull();
  });

  it("keeps the choice open and says why when the README changed meanwhile", async () => {
    const fake = harbor([]);
    fake.state.beforeRead = (times) => {
      if (times === 2) fake.edit(README, "---\nrooms: []\n---\nnew\n");
    };
    await show();
    fireEvent.click(await screen.findByRole("button", { name: "Add to a session" }));
    fireEvent.click(await screen.findByRole("option", { name: "2026-12-20-harbor" }));
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/README has just changed/)),
    );
    expect(screen.getByRole("option", { name: "2026-12-20-harbor" })).toBeVisible();
    expect(fake.at(README)).toBe("---\nrooms: []\n---\nnew\n");
  });

  /** Two clicks before the page is drawn again. */
  const twice = (button: HTMLElement) =>
    act(async () => {
      button.click();
      button.click();
    });
  const edits = () => vi.mocked(sessionLinksEdit).mock.calls.length;

  it("adds once for two quick clicks, and may be asked again after a refusal", async () => {
    const fake = harbor([]);
    fake.state.put = () => ({ outcome: "refused", refused: "read_only" });
    await show();
    fireEvent.click(await screen.findByRole("button", { name: "Add to a session" }));
    await twice(await screen.findByRole("option", { name: "2026-12-20-harbor" }));
    await waitFor(() => expect(toast.error).toHaveBeenCalled());
    await act(async () => {});
    expect(toast.error).toHaveBeenCalledTimes(1);
    expect(edits()).toBe(1);
    fake.state.put = null;
    fireEvent.click(screen.getByRole("option", { name: "2026-12-20-harbor" }));
    await waitFor(() => expect(fake.at(README)).toContain(`rooms: ["${PIER}"]`));
  });

  it("takes out once for two quick clicks, and may be asked again after a refusal", async () => {
    const fake = harbor([PIER]);
    fake.state.put = () => ({ outcome: "refused", refused: "read_only" });
    await show();
    const out = await screen.findByRole("button", {
      name: "Take the room out of 2026-12-20-harbor",
    });
    await twice(out);
    await waitFor(() => expect(toast.error).toHaveBeenCalled());
    await act(async () => {});
    expect(toast.error).toHaveBeenCalledTimes(1);
    expect(edits()).toBe(1);
    fake.state.put = null;
    fireEvent.click(out);
    await waitFor(() => expect(fake.at(README)).toContain("rooms: []"));
  });

  it("takes the room out, in every way the README writes it", async () => {
    const fake = harbor([PIER, "matrix:roomid/x:h", "!pier:h"]);
    await show();
    fireEvent.click(
      await screen.findByRole("button", { name: "Take the room out of 2026-12-20-harbor" }),
    );
    await waitFor(() => expect(fake.at(README)).toContain('rooms: ["matrix:roomid/x:h"]'));
    await waitFor(() =>
      expect(within(screen.getByRole("list")).getAllByRole("listitem")).toHaveLength(1),
    );
    // One that is refused says so, and stays.
    fake.state.put = () => ({ outcome: "refused", refused: "read_only" });
    fireEvent.click(screen.getByRole("button", { name: "Take the room out of 2026-12-24-listed" }));
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/could not change/)),
    );
    expect(within(await row()).getAllByRole("listitem")).toHaveLength(1);
  });
});
