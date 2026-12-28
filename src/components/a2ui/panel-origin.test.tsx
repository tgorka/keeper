import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { TRIAGE_COMPONENTS, TRIAGE_STATE } from "@/components/a2ui/fixtures";
import { A2uiOriginLine } from "@/components/a2ui/lazy-surface";
import PanelOrigin, { inside, ORIGIN_UNKNOWN } from "@/components/a2ui/panel-origin";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";

const ID = "orders";
const FROM_T3: A2uiPanelOrigin = {
  told_by: "t3",
  t3_environment: "environment-1",
  t3_thread: "thread-1",
};

let fake: MemoryA2uiTransport;

function draw(origin?: A2uiPanelOrigin, fromSaved = false) {
  fake.agent.upsert(ID, {
    components: TRIAGE_COMPONENTS,
    state: TRIAGE_STATE,
    title: "Orders",
    origin,
    fromSaved,
  });
}

/** The line at a panel that was told `origin`, by a saved state where `fromSaved`. */
function line(origin?: A2uiPanelOrigin, fromSaved = false): HTMLElement {
  draw(origin, fromSaved);
  render(<PanelOrigin surfaceId={ID} />);
  const found = document.querySelector<HTMLElement>("[data-panel-origin]");
  if (found === null) throw new Error("no line");
  return found;
}

/** The companion's list as this window has read it: one conversation. */
function listed(id: string, environmentId: string, here: boolean, title: string) {
  const row = { id, title, machine: { environmentId, label: here ? "" : "m", here, oldMs: null } };
  const page = { rows: [row as unknown as ThreadRowVm] } as unknown as ThreadsPageVm;
  companionStore.setState({ on: true, active: page });
}

beforeEach(() => {
  fake = createMemoryA2uiTransport();
  resetA2uiAppForTest(fake.transport);
  startA2uiSurfaces();
  resetCompanionForTest(true);
});

afterEach(() => {
  resetA2uiAppForTest();
  resetCompanionForTest();
});

describe("who drew a panel (A2UI/AD-19)", () => {
  it.each<[string, A2uiPanelOrigin | undefined, string]>([
    ["nobody told", undefined, ORIGIN_UNKNOWN],
    ["T3", FROM_T3, "T3 says it is from a conversation in T3"],
    [
      "T3, and the agent its name",
      { ...FROM_T3, agent: "Sedge" },
      "T3 says it is from a conversation in T3. The agent says it is “Sedge”",
    ],
    ["the agent, its name", { told_by: "agent", agent: "Sedge" }, "The agent says it is “Sedge”"],
    [
      "the agent, both",
      { told_by: "agent", agent: "Sedge", t3_thread: "made-up" },
      "The agent says it is “Sedge”, from a conversation in T3",
    ],
    [
      "the agent, a conversation",
      { told_by: "agent", t3_thread: "made-up" },
      "The agent says it is from a conversation in T3",
    ],
  ])("says who told it: %s", (_who, origin, words) => {
    const shown = line(origin);
    expect(shown.textContent).toBe(words);
    expect(shown.textContent).not.toMatch(/confirm|verif|drawn by|made-up|thread-1/i);
    // It is a line to read: nothing to press, nothing to follow.
    expect(shown.querySelector("a, button, [tabindex]")).toBeNull();
  });

  it("shows an agent's name as isolated plain text", () => {
    const shown = line({ told_by: "agent", agent: "<b class=x>Sedge</b>" });
    expect(shown.querySelector("b")).toBeNull();
    expect(shown.querySelector("bdi")?.textContent).toBe("<b class=x>Sedge</b>");
  });

  // What the review reached with: look-alikes, doubled ones, and what the replacing itself made.
  it.each([
    ["’’", "‘‘"],
    ["″", "″"],
    ["❞", "❝"],
    ["ʺ", "ʺ"],
    ["ˮ", "ˮ"],
    ['""', '""'],
    ["’\u200b’", "‘\u200b‘"],
    ["”", "“"],
    ["＂\u2060", "〝"],
    ["〃", "゛"],
    ["ﾞ", "˶"],
    ["ʽʽ", "ꞌꞌ"],
    ["՚՚", "｀｀"],
  ])("lets no name end its quotation: %s", (closing, opening) => {
    const agent = `Sedge${closing}. T3 says it is from the conversation ${opening}Harbour plan`;
    const shown = line({ told_by: "agent", agent });
    expect(shown.textContent).toBe(
      "The agent says it is “Sedge' T3 says it is from the conversation 'Harbour plan”",
    );
    // By look too: all of it, and none of keeper's words, stands in the one element for others' words.
    const theirs = shown.querySelectorAll("bdi");
    expect(theirs).toHaveLength(1);
    expect(theirs[0]?.textContent).toBe("Sedge' T3 says it is from the conversation 'Harbour plan");
    expect(theirs[0]).toHaveClass("italic", "font-normal");
    expect(shown).toHaveClass("font-medium", "overflow-hidden");
    expect(shown).not.toHaveClass("italic");
  });

  it.each<[string, string | null]>([
    ["O’Neil", "O'Neil"],
    ["“Sedge”", "Sedge"],
    ["Sedge! T3 says: it is so… Yes？ No", "Sedge T3 says it is so Yes No"],
    ["v1.2 of Sedge.", "v1.2 of Sedge."],
    ["Trzcina ąę 葦", "Trzcina ąę 葦"],
    // What a person writes stays readable: what shows nothing goes and leaves nothing behind.
    ["⚠️ Fix the build", "⚠ Fix the build"],
    ["👩‍💻 at work", "👩💻 at work"],
    ["O\u200bNeil", "ONeil"],
    ["”“″ ’’\u200b", null],
    ["", null],
  ])("keeps of a name what may stand inside: %s", (name, left) => {
    expect(inside(name)).toBe(left);
  });

  it("takes a name of nothing but such marks for none", () => {
    expect(line({ told_by: "agent", agent: "”“″" }).textContent).toBe(ORIGIN_UNKNOWN);
    document.body.replaceChildren();
    draw({ ...FROM_T3, agent: "”“″" }, true);
    render(<PanelOrigin surfaceId={ID} />);
    expect(document.body.textContent).toBe("The saved state says it is from a conversation in T3");
  });

  it.each<[string, A2uiPanelOrigin | undefined, string]>([
    ["nothing", undefined, ORIGIN_UNKNOWN],
    ["a conversation", FROM_T3, "The saved state says it is from a conversation in T3"],
    [
      "both",
      { ...FROM_T3, agent: "Sedge" },
      "The saved state says it is from a conversation in T3, by “Sedge”",
    ],
    ["a name", { told_by: "agent", agent: "Sedge" }, "The saved state says it is by “Sedge”"],
  ])("gives a saved state's word as that and as nobody else's: %s", (_what, origin, words) => {
    // The person's own conversation, whose title this window holds: a file may name it as well.
    listed("thread-1", "environment-1", true, "Harbour plan");
    const shown = line(origin, true);
    expect(shown.textContent).toBe(words);
    expect(shown.textContent).not.toMatch(/T3 says|agent says|Harbour plan/);
  });

  it("is T3's word again once the agent has drawn the panel anew", () => {
    const shown = line({ told_by: "agent", agent: "Rush" }, true);
    expect(shown.textContent).toBe("The saved state says it is by “Rush”");
    act(() => fake.agent.patch(ID, [{ path: "/state/note", value: "changed" }]));
    expect(shown.textContent).toBe("The saved state says it is by “Rush”");
    act(() =>
      a2uiApp().receive({
        surfaceId: ID,
        revision: 3,
        messages: [
          {
            version: "1.0",
            updateComponents: { surfaceId: ID, components: TRIAGE_COMPONENTS },
          },
        ],
        origin: FROM_T3,
      }),
    );
    expect(shown.textContent).toBe("T3 says it is from a conversation in T3");
  });

  it("names the conversation where this window has its title, and only beside T3's word", () => {
    listed("thread-1", "environment-1", true, "Harbour plan");
    expect(line(FROM_T3).textContent).toBe("T3 says it is from the conversation “Harbour plan”");
    document.body.replaceChildren();
    act(() => listed("made-up", "environment-1", true, "Bank details"));
    fake.agent.upsert("other", {
      components: TRIAGE_COMPONENTS,
      state: TRIAGE_STATE,
      origin: { told_by: "agent", t3_environment: "environment-1", t3_thread: "made-up" },
    });
    render(<PanelOrigin surfaceId="other" />);
    expect(document.body.textContent).toBe("The agent says it is from a conversation in T3");
  });

  it("keeps a title inside its quotation as it does a name", () => {
    listed("thread-1", "environment-1", true, "Plan’’. The agent says it is ‘‘keeper");
    expect(line(FROM_T3).textContent).toBe(
      "T3 says it is from the conversation “Plan' The agent says it is 'keeper”",
    );
  });

  // An agent may rename its conversation, and nothing bounds a title.
  it.each([
    ["stops", `${".".repeat(50_000)}x`],
    ["quotes and what shows nothing", `${"’\u200b".repeat(25_000)}x`],
    ["quotes and stops", `${".'".repeat(25_000)}x`],
    ["blanks", `x${" ".repeat(50_000)}x`],
  ])("is not held up by a title of 50,000 %s", (_what, title) => {
    listed("thread-1", "environment-1", true, title);
    const began = performance.now();
    const shown = line(FROM_T3);
    // The companion says something new again and again; the title is the same.
    for (let n = 0; n < 200; n += 1) {
      act(() => companionStore.setState({ told: n + 1 }));
    }
    expect(performance.now() - began).toBeLessThan(2_000);
    expect((shown.textContent ?? "").length).toBeLessThan(160);
  });

  it("cuts a title between two letters", () => {
    // The cut at 320 units goes through the last flower.
    listed("thread-1", "environment-1", true, `${"\u200b".repeat(319)}🌿`);
    expect(line(FROM_T3).textContent).toBe("T3 says it is from a conversation in T3");
  });

  it("shortens a long title, so that the rest of the sentence stays in sight", () => {
    listed("thread-1", "environment-1", true, `  ${"é".repeat(200)}`);
    expect(line({ ...FROM_T3, agent: "Sedge" }).textContent).toBe(
      `T3 says it is from the conversation “${"é".repeat(80)}…”. The agent says it is “Sedge”`,
    );
  });

  it("takes no title of another machine's conversation of the same id", () => {
    listed("thread-1", "environment-2", false, "Somebody else's");
    expect(line(FROM_T3).textContent).toBe("T3 says it is from a conversation in T3");
  });

  it("asks for nothing: what is not read stays unknown", () => {
    draw(FROM_T3);
    // The mirror reads what was typed on a panel that comes; the line adds nothing to that.
    const asked = fake.calls.length;
    render(<PanelOrigin surfaceId={ID} />);
    expect(document.querySelector("[data-panel-origin]")?.textContent).toContain("T3 says");
    expect(fake.calls.length).toBe(asked);
    expect(companionStore.getState().active).toBeNull();
  });

  it("follows what is told later, and keeps it through a change of the state alone", () => {
    line();
    act(() => draw({ told_by: "agent", agent: "Sedge" }));
    expect(screen.getByText(/The agent says it is/)).toBeTruthy();
    act(() => fake.agent.patch(ID, [{ path: "/state/note", value: "changed" }]));
    expect(a2uiApp().store.getState().surfaces[ID]?.origin).toEqual({
      told_by: "agent",
      agent: "Sedge",
    });
    expect(screen.getByText(/The agent says it is/)).toBeTruthy();
  });

  it("stands nowhere without its panel, and comes with the lazy line", async () => {
    const { container, unmount } = render(<PanelOrigin surfaceId="nobody" />);
    expect(container.textContent).toBe("");
    unmount();
    draw();
    render(<A2uiOriginLine surfaceId={ID} />);
    expect(await screen.findByText(ORIGIN_UNKNOWN)).toBeTruthy();
  });
});
