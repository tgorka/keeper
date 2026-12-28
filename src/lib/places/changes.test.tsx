/**
 * Changes on the map (all-in-river story 4.5), with the real feed, stone and card, and answers as Rust sends them: what a person
 * reads before they say yes, and every press that must not count as one.
 */
import { readFileSync } from "node:fs";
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
import { CANNOT_BE_READ, GONE, NOT_NAMED, STANDS } from "@/components/settings/changes-stone-body";
import { DECIDED, READ_FIRST } from "@/components/settings/decide-change";
import {
  KIND_NOT_KNOWN,
  RULE_TEXTS_NOT_KNOWN,
  TOO_LARGE,
  TOUCHES_RULES,
} from "@/lib/changes/words";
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
import {
  AGAIN_CHANGED_NOTHING,
  ANOTHER_SENDING,
  CHANGED_NOTHING,
  NEWS_MS,
  NO_NEWS,
  NOT_CONFIRMED,
  NOT_SENT,
  proposedChangesStore,
  resetChangesForTest,
  SENDING,
  UNREACHED,
} from "@/lib/stores/proposed-changes";
import { ANSWERED, ChangesPlace } from "./changes";
import { publishedStore } from "./published";
import { requestRiverPlace, resetRequestedPlaceForTest } from "./requested-place";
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
    expect(place()?.reading).toMatchObject({ tone: "warn", text: "4 changes to decide" });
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
    await waitFor(() => expect(rows()).toContain("20 texts wait for you in “Trips”"));
    expect(place()?.face.rows.find((r) => r.id === "texts:s f")?.title).toBe(
      "20 texts wait for you in “\u2068Trips\u2069”",
    );
    // What is counted is a change; the folders are decided there, and counted by themselves.
    expect(place()?.reading.text).toBe("1 change to decide, texts in 1 folder");
    say();
    expect(place()?.reading.text).toBe("Texts in 1 folder to decide");
    fireEvent.click(document.querySelector('[data-place-row="texts:s f"]') as HTMLElement);
    expect(openProposedTexts).toHaveBeenCalledWith(expect.objectContaining({ folder: "f" }));
  });

  it("quotes and isolates a proposed-texts folder title, and marks rule silencing or reactivation in rows", async () => {
    vi.mocked(proposedTextFolders).mockResolvedValue({
      folders: [
        {
          server: "s",
          domain: "tgdrive",
          id: "f-bidi",
          title: "Trips”\u202E",
          link: "keeper://d/tgdrive/node/f-bidi",
          count: 2,
          newest: "n",
          newestAtMs: 1,
        },
      ] as never,
      elsewhere: 0,
      unread: [],
    });
    const rule = { id: "r1", title: "Rules", kind: "Guidance" };
    const two = change("p-two", {
      operations: [
        {
          kind: "create_content",
          names: [rule],
          values: [
            {
              field: "body",
              old: JSON.stringify([{ inline_text: "Existing" }]),
              new: JSON.stringify({ inline_text: "Second" }),
              generated: false,
            },
          ],
          changedSinceProposed: false,
        },
      ],
    });
    const reactivated = change("p-unarch", {
      operations: [
        {
          kind: "unarchive_node",
          names: [{ id: "n1", title: "Home", kind: "Collection", rules: "own" }],
          values: [],
          changedSinceProposed: false,
        },
      ],
    });
    await show(two, reactivated);
    await waitFor(() => expect(rows()).toContain("2 texts wait for you in “Trips’[U+202E]”"));
    expect(place()?.face.rows.find((r) => r.id === "texts:s f-bidi")?.title).toBe(
      "2 texts wait for you in “\u2068Trips’[U+202E]\u2069”",
    );
    const details = (id: string) => place()?.face.rows.find((r) => r.id === id)?.detail ?? "";
    expect(details("p-two")).toContain("Silences a rule for agents");
    expect(details("p-unarch")).toContain("Rules count again");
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

  it.each([
    false,
    true,
  ])("can be rejected, and only that, where the list has no room for it (approvable: %s)", async (approvable) => {
    await show(change("p1", { operations: [], approvable, leftOut: true }));
    expect(rows()).toEqual(["A change the list has no room to show now"]);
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

  it.each<[string, () => Promise<WireDecisionVm>, string]>([
    [
      "refused",
      async () => ({
        ok: false,
        sentence: "keeper-hq refused it: the proposal moved or expired; nothing was applied",
      }),
      CHANGED_NOTHING,
    ],
    ["no answer from the server", async () => ({ ok: false, sentence: UNREACHED }), NOT_SENT],
    ["keeper itself did not answer", () => Promise.reject(new Error("closed")), NOT_SENT],
  ])("stays and says so in keeper's own words: %s", async (_what, answer, says) => {
    vi.mocked(wireProposalDecide).mockImplementation(answer);
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    expect(screen.getByRole("alert").textContent).toBe(says);
    expect(changesDrill.store.getState().at).toBe("p1");
    expect(place()?.reading.text).toBe("2 changes to decide");
    // The list says it too, for whoever comes back to it.
    act(() => changesDrill.back());
    const details = place()?.face.rows.map(({ detail }) => detail?.startsWith(ANSWERED.refused));
    expect(details).toEqual([true, false]);
    // And its card, however often it is opened, until it is answered again.
    await open("p1");
    expect(screen.getByRole("alert").textContent).toBe(says);
    vi.mocked(wireProposalDecide).mockResolvedValue({ ok: true, sentence: null });
    await calmly("Approve");
    expect(sent()).toHaveLength(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("knows the one answer of Rust that is no refusal of keeper-hq's by its own words", () => {
    const rust = readFileSync("src-tauri/crates/keeper-graph/src/wire_list.rs", "utf8");
    expect(rust).toMatch(new RegExp(`DECISION_UNREACHED: &str =\\s*"${UNREACHED}"`));
  });

  it("says nothing of an old refusal once a newer revision stands there", async () => {
    vi.mocked(wireProposalDecide).mockResolvedValue({ ok: false, sentence: "the proposal moved" });
    await show(change("p1"));
    await open("p1");
    await calmly("Approve");
    expect(screen.getByRole("alert")).toHaveTextContent(CHANGED_NOTHING);
    say(change("p1", { revision: "2" }));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(button("Approve")).toBeInTheDocument();
  });

  describe("where nobody confirms the answer", () => {
    beforeEach(() => {
      vi.mocked(wireProposalDecide).mockResolvedValue({ ok: true, sentence: "it may still land" });
    });
    it("stays and says so, sends nothing twice, and the change goes on being listed", async () => {
      const wait = vi.spyOn(globalThis, "setTimeout");
      await show(change("p1"));
      const card = await open("p1");
      await calmly("Approve");
      expect(card.getByText(NOT_CONFIRMED)).toBeInTheDocument();
      expect(button("Approve")).toHaveAttribute("aria-disabled", "true");
      fireEvent.click(button("Approve"));
      fireEvent.click(button("Reject"));
      expect(sent()).toHaveLength(1);
      act(() => changesDrill.back());
      expect(place()?.reading.text).toBe("1 change to decide");
      expect(place()?.face.rows[0].detail).toMatch(new RegExp(`^${ANSWERED.coming}`));

      // For so long without news, and still open: it can be answered again, and what may have been is said.
      const news = wait.mock.calls.find(([, ms]) => ms === NEWS_MS)?.[0] as () => void;
      act(() => news());
      expect(place()?.face.rows[0].detail).toMatch(new RegExp(`^${ANSWERED.silent}`));
      const again = await open("p1");
      expect(again.getByText(NO_NEWS)).toBeInTheDocument();
      vi.mocked(wireProposalDecide).mockResolvedValue({ ok: false, sentence: "it moved" });
      await calmly("Reject");
      expect(sent()[1]).toEqual(["p1", "1", "reject"]);
      expect(screen.getByRole("alert").textContent).toBe(AGAIN_CHANGED_NOTHING);
      wait.mockRestore();
    });

    it("is not the next to be decided, and Rust's word ends it", async () => {
      await show(change("p1"), change("p2"), change("p3"));
      await open("p2");
      await calmly("Approve");
      act(() => changesDrill.open("p1", "p1"));
      vi.mocked(wireProposalDecide).mockResolvedValue({ ok: true, sentence: null });
      await calmly("Approve");
      expect(changesDrill.store.getState().at).toBe("p3");
      say(change("p1"), change("p2", { status: "approved" }), change("p3"));
      expect(place()?.reading.text).toBe("1 change to decide");
    });
  });

  it("says that an answer is being sent, on its card and on the others, and the focus stays", async () => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await show(change("p1"), change("p2"));
    const card = await open("p1");
    await waitFor(() => expect(button("Approve")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
    button("Approve").focus();
    await calmly("Approve");
    expect(card.getByText(SENDING)).toBeInTheDocument();
    // A button that is off gives the focus away, and Escape would lead nowhere.
    expect(document.activeElement).toBe(button("Approve"));
    act(() => changesDrill.open("p2", "p2"));
    expect(screen.getByText(ANOTHER_SENDING)).toBeInTheDocument();
    act(() => changesDrill.open("p1", "p1"));
    button("Approve").focus();
    await act(async () => answer({ ok: false, sentence: "it moved" }));
    expect(screen.queryByText(SENDING)).toBeNull();
    expect(document.activeElement).toBe(button("Approve"));
  });

  it("says why nothing can be pressed on one that is decided and not listed so yet", async () => {
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.open("p1", "p1"));
    expect(screen.getByText(DECIDED.approve)).toBeInTheDocument();
    expect(button("Approve")).toHaveAttribute("aria-disabled", "true");
  });

  it.each<[string, WireDecisionVm, string]>([
    ["came to nothing", { ok: false, sentence: "it moved" }, CHANGED_NOTHING],
    ["is not confirmed", { ok: true, sentence: "it may still land" }, NOT_CONFIRMED],
  ])("tells whoever went on to another change that the answer %s, by the name of the first", async (_what, came, says) => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await show(change("p1"), change("p2", { operations: [archive("Tides")] }));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.open("p2", "p2"));
    await act(async () => answer(came));
    expect(changesDrill.store.getState().at).toBe("p2");
    const said = `Rename the folder “Quay” to “North quay”: ${says}`;
    expect(plain(document.body.textContent)).toContain(said);
    // An unconfirmed word ends once the change no longer waits; a refusal stays to be read (Hand #2b).
    say(change("p1"), change("p2", { operations: [archive("Tides")] }), change("p3"));
    expect(plain(document.body.textContent)).toContain(said);
    say(change("p1", { status: "approved" }), change("p2", { operations: [archive("Tides")] }));
    if (came.ok) expect(plain(document.body.textContent)).not.toContain(says);
    else expect(plain(document.body.textContent)).toContain(said);
  });

  it("does not greet with an answer that came after the person left the stone", async () => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    const drawn = (stone: boolean) => (
      <>
        <ChangesPlace />
        {stone && <Stone />}
      </>
    );
    const { rerender } = render(drawn(true));
    await act(async () => {});
    say(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    rerender(drawn(false));
    await act(async () => {});
    await act(async () => answer({ ok: true, sentence: null }));
    rerender(drawn(true));
    await act(async () => {});
    expect(plain(place()?.face.note)).not.toMatch(/Approved/);
  });
});

describe("where a person stands", () => {
  it("has the focus on the card, also on the one that comes after an answer", async () => {
    await show(change("p1"), change("p2", { operations: [archive("Tides")] }));
    const isOnCard = () => document.activeElement?.tagName;
    // The first loads its code, and comes after everything else; the next comes in one with the stone's own way back.
    await open("p1");
    expect(isOnCard()).toBe("ARTICLE");
    await calmly("Approve");
    expect(screen.getByRole("heading", { name: /Archive the folder/ })).toBeInTheDocument();
    expect(isOnCard()).toBe("ARTICLE");
  });

  it("draws no card under another view", async () => {
    await show(change("p1"));
    await open("p1");
    act(() => primaryViewStore.setState({ view: "inbox" }));
    expect(screen.queryByRole("article")).toBeNull();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    expect(screen.getByRole("article")).toBeInTheDocument();
  });

  it("says no more what was decided here once the next was decided elsewhere", async () => {
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    expect(screen.getByText(/^Approved: /)).toBeInTheDocument();
    say(change("p2", { status: "rejected", approvable: false }));
    expect(screen.queryByText(/^Approved: /)).toBeNull();
    expect(screen.getByText(STANDS.rejected)).toBeInTheDocument();
  });

  it("says it no more to who comes back to the stone", async () => {
    await show(change("p1"), change("p2"));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.back());
    expect(plain(place()?.face.note)).toMatch(/^Approved: /);
    act(() => place()?.face.onLeave?.());
    expect(place()?.face.note).toBeNull();
  });

  it("finds the place standing while the map is on its way there, though nothing waits any more", async () => {
    requestRiverPlace("changes");
    render(<ChangesPlace />);
    await act(async () => {});
    say();
    expect(place()).toBeDefined();
    act(() => resetRequestedPlaceForTest());
    await waitFor(() => expect(place()).toBeUndefined(), { timeout: 3_000 });
  });

  it("goes on to the change after the one that was answered, and from the last to the one before", async () => {
    await show(change("p1"), change("p2"), change("p3"));
    await open("p2");
    await calmly("Approve");
    expect(changesDrill.store.getState().at).toBe("p3");
    await calmly("Approve");
    expect(changesDrill.store.getState().at).toBe("p1");
  });

  it.each<[string, Partial<WireProposalVm>, Partial<WireProposalVm>]>([
    ["an operation", {}, { operations: [rename("Quay", "South quay")] }],
    [
      "what a result was made from",
      { module: "files", handIn: { place: named("Notes"), sources: [named("Quay")] } },
      { module: "files", handIn: { place: named("Notes"), sources: [named("Bank")] } },
    ],
    ["when it says that it happened", {}, { eventTimeMs: 1 }],
    ["why it was kept", { gated: true }, { gated: true, gatedBy: "rules" }],
  ])("wants another look when %s changes in the same revision", async (_what, was, is) => {
    await show(change("p1", was));
    await open("p1");
    await waitFor(() => expect(button("Approve")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
    say(change("p1", { ...was, ...is }));
    fireEvent.click(button("Approve"));
    expect(sent()).toEqual([]);
    await calmly("Approve");
    expect(sent()).toHaveLength(1);
  });
});

describe("a card longer than what shows of it", () => {
  /** The card is 1,000 pixels long and begins at `top`, with its buttons near its end; the window shows 768. */
  const long = (top: number) =>
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.closest("[data-over-card]") !== null) return new DOMRect(0, 2_000, 400, 30);
      const isButtons = this.querySelector(":scope > button") !== null || this.matches("button");
      return isButtons ? new DOMRect(0, top + 900, 400, 36) : new DOMRect(0, top, 400, 1_000);
    });
  afterEach(() => void vi.restoreAllMocks());

  it("is not approved before all of it was in sight, says so, and can be rejected", async () => {
    // Somebody jumped to its end: the first part was never there.
    const rects = long(-300);
    await show(change("p1"));
    const card = await open("p1");
    await waitFor(() => expect(button("Reject")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
    expect(button("Approve")).toHaveAttribute("aria-disabled", "true");
    expect(card.queryByText(READ_FIRST)).toBeNull();
    fireEvent.click(button("Approve"));
    const alert = card.getByRole("alert");
    expect(alert).toHaveTextContent(READ_FIRST);
    expect(alert).toHaveClass("bg-popover");
    expect(sent()).toEqual([]);
    // It is read from its top, and then it can be approved and nothing is said any more.
    rects.mockRestore();
    long(0);
    await waitFor(() => expect(card.queryByText(READ_FIRST)).toBeNull(), { timeout: 3_000 });
    vi.restoreAllMocks();
    long(-300);
    await calmly("Approve");
    expect(sent()).toEqual([["p1", "1", "approve"]]);
  });

  it("does not re-show Read the rest first unprompted when the proposal updates in place", async () => {
    const rects = long(-300);
    await show(change("p1"));
    const card = await open("p1");
    await waitFor(() => expect(button("Reject")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
    fireEvent.click(button("Approve"));
    expect(card.getByRole("alert")).toHaveTextContent(READ_FIRST);
    rects.mockRestore();
    long(0);
    await waitFor(() => expect(card.queryByText(READ_FIRST)).toBeNull(), { timeout: 3_000 });
    // In-place update in the same revision resets whole to false, but must not pop READ_FIRST back up.
    say(change("p1", { eventTimeMs: 123_456 }));
    await act(async () => {});
    expect(card.queryByText(READ_FIRST)).toBeNull();
  });
});

describe("second review mends on the stone", () => {
  it("disables Approve for create_content on an existing rule without old texts and for an edge without endpoints", async () => {
    const rule = { id: "r1", title: "Rules", kind: "Guidance" };
    const noOld = change("p-rule", {
      operations: [
        {
          kind: "create_content",
          names: [rule],
          values: [
            {
              field: "body",
              old: null,
              new: JSON.stringify({ inline_text: "Hi" }),
              generated: false,
            },
          ],
          changedSinceProposed: false,
        },
      ],
    });
    const noEdges = change("p-edge", {
      operations: [
        {
          kind: "archive_edge",
          names: [{ id: "e1", title: "contains edge" }],
          values: [],
          changedSinceProposed: false,
        },
      ],
    });
    await show(noOld, noEdges);
    const ruleCard = await open("p-rule");
    expect(ruleCard.getByText(RULE_TEXTS_NOT_KNOWN)).toBeInTheDocument();
    expect(ruleCard.getByText(CANNOT_BE_READ)).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();

    act(() => changesDrill.back());
    const edgeCard = await open("p-edge");
    expect(edgeCard.getByText(NOT_NAMED)).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();
  });

  it("renders an empty text outside blockquote and escapes kind/field in the folded record", async () => {
    const p = change("p-empty", {
      operations: [
        {
          kind: "update_node",
          names: [{ id: "n1", title: "Quay", kind: "Collection" }],
          values: [
            {
              field: "description",
              old: JSON.stringify("An empty text"),
              new: JSON.stringify(""),
              generated: false,
            },
            { field: "bad\u202Efield", old: null, new: JSON.stringify(1), generated: false },
          ],
          changedSinceProposed: false,
        },
        {
          kind: "odd\u202Eop",
          names: [],
          values: [],
          changedSinceProposed: false,
        },
      ],
      counts: [{ kind: "odd\u202Ekind", count: 1 }],
    });
    await show(p);
    await open("p-empty");
    const article = screen.getByRole("article");
    const quotes = [...article.querySelectorAll("blockquote")];
    // Literal "An empty text" is in blockquote (alongside the unknown member's "1"); empty string "" is rendered as a plain <p> outside blockquote.
    expect(quotes.map((el) => el.textContent)).toEqual(["An empty text", "1"]);
    const emptyP = [...article.querySelectorAll("p")].find(
      (el) => el.textContent === "An empty text",
    );
    expect(emptyP).toBeDefined();
    // Folded record quotes & isolates field, operation kind, and count kind (no raw bidi control).
    const details = article.querySelector("details");
    expect(details?.textContent).toContain("bad[U+202E]field");
    expect(details?.textContent).toContain("odd[U+202E]op");
    expect(details?.textContent).toContain("odd[U+202E]kind");
    expect(details?.textContent).not.toContain("\u202E");
  });

  it("keeps refusal visible when p1/1 moves to p1/2 in flight, and does not erase refusal on stream push", async () => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await show(change("p1", { revision: "1" }), change("p2", { operations: [archive("Tides")] }));
    await open("p1");
    await calmly("Approve");
    // Stream pushes revision 2 while rev 1's decision is in flight.
    say(change("p1", { revision: "2" }), change("p2", { operations: [archive("Tides")] }));
    await act(async () => answer({ ok: false, sentence: "proposal_stale" }));
    expect(
      document.querySelector("[data-changes-stone-body] [role=status]")?.textContent,
    ).toContain(CHANGED_NOTHING);
    // Refusal shown on p2 is not wiped when p1 leaves open in the next stream push.
    let answer2: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer2 = resolve)));
    await calmly("Approve");
    act(() => changesDrill.open("p2", "p2"));
    await act(async () => answer2({ ok: false, sentence: "proposal_stale" }));
    say(
      change("p1", { revision: "2", status: "expired", approvable: false }),
      change("p2", { operations: [archive("Tides")] }),
    );
    expect(
      document.querySelector("[data-changes-stone-body] [role=status]")?.textContent,
    ).toContain(CHANGED_NOTHING);
  });

  it("clears the stone's unconfirmed banner once the 30 s timer flips it to silent", async () => {
    let answer: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await show(change("p1"), change("p2", { operations: [archive("Tides")] }));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.open("p2", "p2"));
    await act(async () => answer({ ok: true, sentence: "pending" }));
    expect(
      document.querySelector("[data-changes-stone-body] [role=status]")?.textContent,
    ).toContain(NOT_CONFIRMED);
    // Simulate the 30 s NEWS_MS timeout flipping confirmed from "coming" to "silent".
    act(() =>
      proposedChangesStore.setState(({ decided }) => ({
        decided: { ...decided, "p1/1": { decision: "approve", confirmed: "silent" } },
      })),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-changes-stone-body] [role=status]")?.textContent).toBe(
        "",
      ),
    );
  });

  it("blocks Approve on merge_nodes missing an edge in op.edges, preserves spaces in QuotedData, and deduplicates row warnings", async () => {
    const mergeMissingEdge = change("p-merge-edge", {
      operations: [
        {
          kind: "merge_nodes",
          names: [
            { id: "n1", title: "My  Notes", kind: "Collection" },
            { id: "n2", title: "Old", kind: "Collection" },
          ],
          values: [
            { field: "target_revision", old: null, new: JSON.stringify("1"), generated: false },
            { field: "absorbed", old: null, new: JSON.stringify([{ id: "n2" }]), generated: false },
            {
              field: "edges",
              old: null,
              new: JSON.stringify([{ id: "e-missing" }]),
              generated: false,
            },
          ],
          changedSinceProposed: false,
        },
      ],
    });
    const dupRule = change("p-dup-rule", {
      operations: [
        {
          kind: "create_content",
          names: [{ id: "r1", title: "Rules", kind: "Guidance" }],
          mentions: [{ id: "f1", title: "guide.md", kind: "Resource" }],
          values: [
            {
              field: "body",
              old: JSON.stringify([{ inline_text: "Existing rule." }]),
              new: JSON.stringify({
                external_ref: { kind: "internal", resource_node_id: "f1" },
              }),
              generated: false,
            },
          ],
          changedSinceProposed: false,
        },
      ],
    });
    await show(mergeMissingEdge, dupRule);
    const listRow = place()?.face.rows.find((row) => row.id === "p-dup-rule");
    const count = listRow?.detail?.split("Silences a rule for agents").length ?? 0;
    expect(count).toBe(2); // appears exactly once, not duplicated for TWO_TEXTS + TAKEN_TEXT

    const card = await open("p-merge-edge");
    expect(card.getByText(NOT_NAMED)).toBeInTheDocument();
    expect(button("Approve")).toBeDisabled();
    const qEl = screen.getByRole("article").querySelector("q");
    expect(qEl?.className).toContain("whitespace-pre-wrap");
  });

  it("clears NOT_CONFIRMED when a rejected expired proposal confirms, and skips it if already decided in the stream", async () => {
    let answer1: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValueOnce(
      new Promise((resolve) => (answer1 = resolve)),
    );
    await show(
      change("p1", { status: "expired", approvable: false }),
      change("p2", { operations: [archive("Tides")] }),
    );
    act(() => changesDrill.open("p1", "p1"));
    await screen.findByRole("article");
    await calmly("Reject");
    act(() => changesDrill.open("p2", "p2"));
    await act(async () => answer1({ ok: true, sentence: "pending" }));
    expect(
      document.querySelector("[data-changes-stone-body] [role=status]")?.textContent,
    ).toContain(NOT_CONFIRMED);
    // Once Rust pushes p1 as rejected, the expired-rejection pending banner clears immediately.
    say(
      change("p1", { status: "rejected", approvable: false }),
      change("p2", { operations: [archive("Tides")] }),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-changes-stone-body] [role=status]")?.textContent).toBe(
        "",
      ),
    );

    // If Rust already pushed p2 as approved before the pending decision reply resolves, never show NOT_CONFIRMED.
    let answer2: (one: WireDecisionVm) => void = () => {};
    vi.mocked(wireProposalDecide).mockReturnValueOnce(
      new Promise((resolve) => (answer2 = resolve)),
    );
    say(change("p2", { operations: [archive("Tides")] }), change("p3"));
    await calmly("Approve");
    act(() => changesDrill.open("p3", "p3"));
    say(
      change("p2", { status: "approved", approvable: false, operations: [archive("Tides")] }),
      change("p3"),
    );
    await act(async () => answer2({ ok: true, sentence: "pending" }));
    expect(document.querySelector("[data-changes-stone-body] [role=status]")?.textContent).toBe("");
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
    // Not only while the card is new: however long it has stood.
    await waitFor(() => expect(button("Approve")).not.toHaveAttribute("aria-disabled"), {
      timeout: 3_000,
    });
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
    await show(change("p1"), change("p2"), change("p3"));
    await open("p1");
    await calmly("Approve");
    act(() => changesDrill.open("p3", "p3"));
    await act(() => new Promise((resolve) => setTimeout(resolve, 700)));
    fireEvent.click(button("Approve"));
    expect(sent()).toHaveLength(1);
    await act(async () => answer({ ok: true, sentence: null }));
    // Whoever went on meanwhile is not brought elsewhere: the next after the first would be the second.
    expect(changesDrill.store.getState().at).toBe("p3");
    expect(sent()).toHaveLength(1);
  });
});
