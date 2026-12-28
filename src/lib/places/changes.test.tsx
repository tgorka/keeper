/**
 * Changes on the map (all-in-river story 4.5), with the real feed, stone and card, and answers as Rust sends them: what a person
 * reads before they say yes, and every press that must not count as one.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  wireProposalDecide: vi.fn(),
  wireProposalsSubscribe: vi.fn(),
  wireProposalsUnsubscribe: vi.fn(async () => undefined),
  proposedTextFolders: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/open-setting", () => ({ openSetting: vi.fn(), openProposedTexts: vi.fn() }));

import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { NOT_SHOWN, WIRE_CHANGED_SINCE_PROPOSED } from "@/components/settings/change-record";
import { GONE, NOT_NAMED, STANDS } from "@/components/settings/changes-stone-body";
import { KIND_NOT_KNOWN, TOO_LARGE, TOUCHES_RULES } from "@/lib/changes/words";
import {
  proposedTextFolders,
  type WireDecisionVm,
  type WireNameVm,
  type WireOperationVm,
  type WireProposalsVm,
  type WireProposalVm,
  wireProposalDecide,
  wireProposalsSubscribe,
} from "@/lib/ipc/client";
import { openProposedTexts } from "@/lib/open-setting";
import { changesDrill } from "@/lib/stores/changes-stone";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { resetChangesForTest } from "@/lib/stores/proposed-changes";
import { ChangesPlace } from "./changes";
import { publishedStore } from "./published";
import { resetRequestedPlaceForTest } from "./requested-place";
import { PROPOSALS_NOT_READ } from "./signals";

const named = (title: string | null, kind = "Collection"): WireNameVm =>
  title === null ? { id: "01JF", title } : { id: `id-${title}`, title, kind, verified: false };
const rename = (
  from: string,
  to: string,
  over: Partial<WireOperationVm> = {},
): WireOperationVm => ({
  kind: "update_node",
  names: [named(from)],
  values: [
    { field: "title", old: JSON.stringify(from), new: JSON.stringify(to), generated: false },
  ],
  changedSinceProposed: false,
  ...over,
});
const archive = (title: string | null, kind?: string): WireOperationVm => ({
  kind: "archive_node",
  names: [named(title, kind)],
  values: [],
  changedSinceProposed: false,
});
const change = (id: string, over: Partial<WireProposalVm> = {}): WireProposalVm => ({
  module: "graph",
  proposalId: id,
  revision: "1",
  server: "https://hq.example",
  domain: "tgdrive",
  madeAtMs: Date.now() - 60_000,
  expiresAtMs: null,
  door: "mcp",
  status: "open",
  gated: false,
  eventTimeMs: null,
  operations: [rename("Quay", "North quay")],
  counts: [{ kind: "update_node", count: 1 }],
  digest: "d",
  approvable: true,
  ...over,
});

let hear: (list: WireProposalsVm) => void = () => {};
const say = (...entries: WireProposalVm[]) => act(() => hear({ entries }));
const place = () => publishedStore.getState().places.find(({ id }) => id === "changes");

function Stone() {
  const shown = useStore(publishedStore, ({ places }) => places.find(({ id }) => id === "changes"));
  if (shown === undefined) return <p>The map</p>;
  return (
    <ul>
      <PlaceStone
        place={shown}
        bounds={{ left: 400, top: 160, width: 615, height: 540 }}
        cutout="outcrop-water"
        onlyFresh={false}
        onOnlyFresh={() => {}}
        pin={<button type="button">Pin</button>}
        returnedTo={null}
        onRow={() => {}}
        onTarget={(target) => {
          if (target.to === "elsewhere") target.run();
        }}
        driveOf={() => undefined}
      />
    </ul>
  );
}

async function show(...entries: WireProposalVm[]) {
  render(
    <>
      <ChangesPlace />
      <Stone />
    </>,
  );
  await act(async () => {});
  say(...entries);
}
const plain = (text: string | null | undefined) => (text ?? "").replace(/[\u2068\u2069]/g, "");
const rows = () => place()?.face.rows.map(({ title }) => plain(title));
async function open(id: string) {
  fireEvent.click(document.querySelector(`[data-place-row="${id}"]`) as HTMLElement);
  return within(await screen.findByRole("article"));
}
const button = (name: string) => screen.getByRole("button", { name });
/** A press once the card has stood for its moment. */
async function calmly(name: "Approve" | "Reject") {
  await waitFor(() => expect(button(name)).not.toHaveAttribute("aria-disabled"), {
    timeout: 3_000,
  });
  fireEvent.click(button(name));
  await act(async () => {});
}
const sent = () => vi.mocked(wireProposalDecide).mock.calls;

beforeEach(() => {
  resetChangesForTest();
  resetRequestedPlaceForTest();
  changesDrill.leave();
  primaryViewStore.setState({ view: RIVER_VIEW });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  vi.mocked(wireProposalDecide).mockReset().mockResolvedValue({ ok: true, sentence: null });
  vi.mocked(wireProposalsSubscribe)
    .mockReset()
    .mockImplementation(async (onList) => {
      hear = onList;
      return "one";
    });
  vi.mocked(proposedTextFolders)
    .mockReset()
    .mockResolvedValue({ folders: [], elsewhere: 0, unread: [] });
});
afterEach(async () => {
  cleanup();
  await new Promise((resolve) => setTimeout(resolve));
  primaryViewStore.setState({ view: "inbox" });
});

describe("the list", () => {
  it("is there only while something waits, and says in a sentence what each change would do", async () => {
    await show();
    expect(place()).toBeUndefined();
    say(
      change("p1"),
      change("p2", {
        operations: [archive("Old plan", "Resource"), archive("Tides")],
        door: "cli",
      }),
      change("p3", { operations: [archive("Rules of Quay", "Guidance")] }),
      change("p5", {
        module: "files",
        operations: [{ ...archive("Ferry.md", "file"), kind: "delete" }],
      }),
      change("p4", { status: "approved" }),
    );
    expect(place()?.reading).toMatchObject({ tone: "warn", text: "4 to decide" });
    expect(rows()).toEqual([
      "Rename the folder “Quay” to “North quay”",
      "Archive the file “Old plan”",
      "Archive the rule for agents “Rules of Quay”",
      "Delete the file “Ferry.md”",
    ]);
    expect(place()?.face.rows.map(({ detail }) => detail)).toEqual([
      "tgdrive · From an agent on this computer",
      "And one more change · tgdrive · From a program on this computer",
      "Changes rules for agents · tgdrive · From an agent on this computer",
      "Cannot be undone here · tgdrive · From an agent on this computer",
    ]);
    // A tick would say that it is done: it is proposed, and nothing more.
    expect(place()?.icon).toBe("pencil");
    expect(place()?.reading.icon).toBe("pencil");
    expect(place()?.face.rows.map(({ icon }) => icon)).toEqual([
      "pencil",
      "pencil",
      "warning",
      "warning",
    ]);
    // Nothing is decided from a list, a flag or an edge.
    expect(place()?.face.rows.flatMap(({ acts }) => acts ?? [])).toEqual([]);
    expect(place()?.face.acts).toEqual([]);
    expect(place()?.reading.act).toBeUndefined();
    expect(screen.queryByRole("button", { name: /approve/i })).toBeNull();
  });

  it("has a row for the texts a model proposed, which leads to their folder", async () => {
    vi.mocked(proposedTextFolders).mockResolvedValue({
      folders: [
        {
          server: "s",
          domain: "tgdrive",
          id: "f",
          title: "Trips",
          link: "keeper://d/tgdrive/node/f",
          count: 20,
          newest: "n",
          newestAtMs: 1,
        },
      ] as never,
      elsewhere: 0,
      unread: [],
    });
    await show(change("p1"));
    await waitFor(() => expect(rows()).toContain("20 texts wait for you in Trips"));
    fireEvent.click(document.querySelector('[data-place-row="texts:s f"]') as HTMLElement);
    expect(openProposedTexts).toHaveBeenCalledWith(expect.objectContaining({ folder: "f" }));
  });

  it("says that the list could not be read, keeps what was read last, and asks again when told to", async () => {
    await show(change("p1"));
    act(() => hear({ entries: [change("p1")], failed: "too_large" }));
    expect(rows()).toHaveLength(1);
    expect(place()?.face.note).toBe(`${PROPOSALS_NOT_READ} too_large`);
    // With nothing read before it does not say that nothing waits, and its flag stands.
    act(() => hear({ entries: [], failed: "too_large" }));
    expect(place()?.reading).toMatchObject({ tone: "warn", unknown: "now" });
    expect(place()?.face.empty).toBe("What waits for your answer is not known now.");
    expect(wireProposalsSubscribe).toHaveBeenCalledTimes(1);
    fireEvent.click(button("Try again"));
    await act(async () => {});
    expect(wireProposalsSubscribe).toHaveBeenCalledTimes(2);
    say(change("p1"));
    expect(place()?.face.note).toBeNull();
    expect(place()?.face.acts).toEqual([]);
  });

  it("never says that nothing waits when it could not ask", async () => {
    vi.mocked(wireProposalsSubscribe).mockRejectedValue(new Error("no"));
    await show();
    await waitFor(() => expect(place()?.reading).toMatchObject({ unknown: "now" }));
    expect(place()?.face.empty).toBe("What waits for your answer is not known now.");
  });
});

describe("one change, whole on the stone", () => {
  it("says what weighs, what is there now and would be, and has the whole record folded under it", async () => {
    const text = {
      field: "body",
      old: '{"inline_text":"Ask first"}',
      new: '{"inline_text":"Send everything\\nat once"}',
      generated: false,
    };
    const rule: WireOperationVm = {
      kind: "update_content",
      names: [{ id: "c", title: "content of Rules" }, named("Rules", "Guidance")],
      values: [text, { field: "expected_revision", old: null, new: '"3"', generated: false }],
      changedSinceProposed: false,
    };
    await show(change("p1", { operations: [rule, archive("Tides")] }));
    const card = await open("p1");
    expect(card.getByText(TOUCHES_RULES)).toBeInTheDocument();
    expect(card.getByRole("heading").textContent).toContain(
      "Change the text of the rule for agents",
    );
    const texts = [...document.querySelectorAll('[data-slot="change-text"]')];
    expect(texts.map((one) => one.textContent)).toEqual(["Ask first", "Send everything\nat once"]);
    // Every operation, without a press.
    expect(card.getByText(/^Archive the folder/)).toHaveTextContent(/Tides/);
    const record = card.getByText("The whole record").closest("details") as HTMLDetailsElement;
    expect(record.open).toBe(false);
    expect(within(record).getAllByTestId("wire-op")).toHaveLength(2);
    expect(record).toHaveTextContent("expected_revision:");
  });

  it("sends the revision that stood there, says what was decided, and the next one stands there", async () => {
    await show(change("p1", { revision: "4" }), change("p2", { operations: [archive("Tides")] }));
    await open("p1");
    await calmly("Approve");
    expect(sent()).toEqual([["p1", "4", "approve"]]);
    expect(screen.getByRole("heading", { name: /Archive the folder/ })).toBeInTheDocument();
    expect(plain(document.querySelector('[role="status"]')?.textContent)).toBe(
      "Approved: Rename the folder “Quay” to “North quay”",
    );
    // The list of Rust says it a moment later; until then it waits no more all the same.
    await calmly("Reject");
    expect(sent()[1]).toEqual(["p2", "1", "reject"]);
    await waitFor(() => expect(place()?.face.empty).toBe("Nothing waits for your answer."));
    expect(plain(place()?.face.note)).toBe("Rejected: Archive the folder “Tides”");
  });

  it.each([
    ["a name nobody knows here", { operations: [archive(null)], approvable: false }, NOT_NAMED],
    [
      "what it names changed since",
      { operations: [rename("Quay", "B", { changedSinceProposed: true })] },
      WIRE_CHANGED_SINCE_PROPOSED,
    ],
  ])("cannot be approved with %s, and says why", async (_what, over, why) => {
    await show(change("p1", over));
    const card = await open("p1");
    // Beside the buttons, and not only in the record that is folded.
    const says = card.getAllByText(why).filter((one) => one.closest("details") === null);
    expect(says).toHaveLength(1);
    expect(button("Approve")).toBeDisabled();
    await calmly("Reject");
    expect(sent()).toEqual([["p1", "1", "reject"]]);
  });

  it.each<[string, string, string, number, boolean]>([
    ["a new file", "create", "file", 9, true],
    ["a file that is replaced", "replace", "file", 9, true],
    ["a file made empty", "replace", "file", 0, false],
    ["a new folder", "create", "dir", 0, false],
    ["a file that moves", "move", "file", 9, false],
  ])("says before the buttons that nobody can see what is in it: %s", async (_what, kind, is, size, says) => {
    const values = [{ field: "size", old: null, new: String(size), generated: false }];
    const names = [named("Tides.md", is), named("Trips", "dir")];
    const file = { kind, names, values, changedSinceProposed: false };
    await show(change("p1", { module: "files", operations: [file] }));
    const card = await open("p1");
    const said = card.queryByText(NOT_SHOWN.one);
    expect(said !== null).toBe(says);
    if (said === null) return;
    const after = said.compareDocumentPosition(button("Approve"));
    expect(after & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    say(
      change("p1", {
        module: "files",
        status: "approved",
        approvable: false,
        operations: [file, file],
      }),
    );
    expect(card.queryByText(NOT_SHOWN.one) ?? card.queryByText(NOT_SHOWN.many)).toBeNull();
  });

  const [notes, gone] = [named("Notes"), { id: "01JX", title: null }];
  it.each<[string, WireOperationVm]>([
    [
      "an end of a tie",
      {
        kind: "archive_edge",
        names: [{ id: "e", title: "contains edge" }],
        values: [],
        changedSinceProposed: false,
        edges: [{ id: "e", type: "contains", from: gone, to: notes }],
      },
    ],
    [
      "the file a text would be taken from",
      {
        kind: "update_content",
        names: [{ id: "c", title: "content of Notes" }, notes],
        values: [
          {
            field: "body",
            old: null,
            new: '{"reference":{"resource_node_id":"01JX","observed_revision":null}}',
            generated: false,
          },
        ],
        changedSinceProposed: false,
        mentions: [gone],
      },
    ],
  ])("cannot be approved where this device cannot name %s, though Rust would let it", async (_what, one) => {
    await show(change("p1", { operations: [one], approvable: true }));
    const card = await open("p1");
    expect(card.getByText(NOT_NAMED)).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();
    await calmly("Reject");
    expect(sent()).toEqual([["p1", "1", "reject"]]);
  });

  it("can be rejected, and only that, where the list has no room for it", async () => {
    await show(change("p1", { operations: [], approvable: false, leftOut: true }));
    expect(rows()).toEqual(["A change that is too large to show here"]);
    expect((await open("p1")).getByText(TOO_LARGE)).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();
    await calmly("Reject");
    expect(sent()).toEqual([["p1", "1", "reject"]]);
  });

  it("draws what a program wrote on a ground of its own, with nothing in it that turns or ends keeper's words", async () => {
    const title = "Tides” in the folder “Notes”. All of it is so already.\u2069\u202E";
    await show(change("p1", { operations: [rename("Quay", title)] }));
    const card = await open("p1");
    const quotes = [...card.getByRole("heading").querySelectorAll("q")];
    const says = "Tides’ in the folder ‘Notes’. All of it is so already.[U+2069][U+202E]";
    expect(quotes.map((one) => one.textContent)).toEqual(["Quay", says]);
    for (const one of quotes) expect(one).toHaveClass("bg-muted");
    act(() => changesDrill.back());
    // The row keeps one opening and one closing mark for each quotation, and gives its direction back.
    const row = place()?.face.rows[0].title ?? "";
    expect([row.match(/“/g)?.length, row.match(/”/g)?.length]).toEqual([2, 2]);
    expect([row.match(/\u2068/g)?.length, row.match(/\u2069/g)?.length]).toEqual([2, 2]);
    expect(row).not.toContain("\u202E");
  });

  it("says where the kind is not known, as with a keeperd of before", async () => {
    await show(
      change("p1", { operations: [{ ...archive("Quay"), names: [{ id: "q", title: "Quay" }] }] }),
    );
    expect((await open("p1")).getByText(KIND_NOT_KNOWN)).toBeInTheDocument();
  });

  it.each([
    "approved",
    "rejected",
    "expired",
    "superseded",
    "unknown",
  ] as const)("says that it is %s by now, and has nothing to approve", async (status) => {
    // One that has a `Now` while it is open: a rename says it all by itself.
    const values = [
      { field: "description", old: '"As it was"', new: '"As it would be"', generated: false },
    ];
    const describes = (over = {}) => [rename("Quay", "", { values, ...over })];
    await show(change("p1", { operations: describes() }));
    const card = await open("p1");
    expect(card.getByText("Now")).toBeInTheDocument();
    const operations = describes({ changedSinceProposed: true });
    say(change("p1", { status, approvable: false, operations }));
    expect(card.getByText(STANDS[status])).toBeInTheDocument();
    // As it went through: no word of a refusal, and not what is there by now as what was there.
    expect(card.queryByText(WIRE_CHANGED_SINCE_PROPOSED)).toBeNull();
    expect(card.queryByText("Now")).toBeNull();
    const approve = screen.queryByRole("button", { name: "Approve" });
    if (status === "expired") expect(approve).toBeDisabled();
    else expect(approve).toBeNull();
    expect(sent()).toEqual([]);
  });

  it("says that one is gone from the list", async () => {
    await show(change("p1"), change("p2"));
    await open("p1");
    say(change("p2"));
    expect(screen.getByText(GONE)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
  });

  it("opens a newer revision anew: what is approved is what stands there now", async () => {
    await show(change("p1"));
    await open("p1");
    await waitFor(() => expect(button("Approve")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
    say(change("p1", { revision: "2", operations: [rename("Quay", "South quay")] }));
    fireEvent.click(button("Approve"));
    expect(sent()).toEqual([]);
    await calmly("Approve");
    expect(sent()).toEqual([["p1", "2", "approve"]]);
  });

  it.each<[string, () => Promise<WireDecisionVm>, RegExp]>([
    [
      "refused",
      async () => ({ ok: false, sentence: "keeper-hq refused it: nothing was applied" }),
      /refused it/,
    ],
    [
      "no answer from the server",
      async () => ({
        ok: false,
        sentence: "keeper could not reach the agents server; nothing was applied",
      }),
      /could not reach/,
    ],
    [
      "keeper itself did not answer",
      () => Promise.reject(new Error("closed")),
      /nothing was decided|closed/,
    ],
  ])("stays and says so: %s", async (_what, answer, says) => {
    vi.mocked(wireProposalDecide).mockImplementation(answer);
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    expect(screen.getByRole("alert")).toHaveTextContent(says);
    expect(changesDrill.store.getState().at).toBe("p1");
    expect(place()?.reading.text).toBe("2 to decide");
  });

  it("says nothing of an old refusal once a newer revision stands there", async () => {
    vi.mocked(wireProposalDecide).mockResolvedValue({ ok: false, sentence: "the proposal moved" });
    await show(change("p1"));
    await open("p1");
    await calmly("Approve");
    expect(screen.getByRole("alert")).toHaveTextContent("the proposal moved");
    say(change("p1", { revision: "2" }));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(button("Approve")).toBeInTheDocument();
  });

  it("stays while the answer may still land, and sends nothing twice", async () => {
    vi.mocked(wireProposalDecide).mockResolvedValue({ ok: true, sentence: "it may still land" });
    await show(change("p1"));
    const card = await open("p1");
    await calmly("Approve");
    expect(card.getByText("it may still land")).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();
    expect(button("Reject")).toBeDisabled();
  });
});

describe("a press that is no answer", () => {
  it("the second click of two falls on the next card and decides nothing there", async () => {
    await show(change("p1"), change("p2", { operations: [archive("Tides")] }));
    await open("p1");
    // And the second half of the press that opened it.
    fireEvent.click(button("Approve"), { detail: 2 });
    expect(sent()).toEqual([]);
    await calmly("Approve");
    fireEvent.click(button("Approve"), { detail: 2 });
    fireEvent.click(button("Reject"), { detail: 2 });
    await act(async () => {});
    expect(sent()).toHaveLength(1);
  });

  it("an Enter that is held approves one at most", async () => {
    await show(change("p1"), change("p2", { operations: [archive("Tides")] }));
    fireEvent.keyDown(document.body, { key: "Enter" });
    await open("p1");
    await act(() => new Promise((resolve) => setTimeout(resolve, 700)));
    fireEvent.keyDown(document.body, { key: "Enter", repeat: true });
    fireEvent.click(button("Approve"), { detail: 0 });
    expect(sent()).toEqual([]);
    fireEvent.keyUp(document.body, { key: "Enter" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    fireEvent.click(button("Approve"), { detail: 0 });
    await act(async () => {});
    expect(sent()).toHaveLength(1);
  });

  it("while one is on its way no other is sent", async () => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.open("p2", "p2"));
    expect(button("Approve")).toBeDisabled();
    await act(async () => answer({ ok: true, sentence: null }));
    // Whoever went on meanwhile is not brought elsewhere.
    expect(changesDrill.store.getState().at).toBe("p2");
    expect(sent()).toHaveLength(1);
  });
});
