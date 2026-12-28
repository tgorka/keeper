/** The panel as a person uses it, over the real editor (E05-REQ-11, E05-REQ-13, E05-REQ-14, OKR-7). */
import { completionStatus, currentCompletions, selectedCompletion } from "@codemirror/autocomplete";
import { EditorView } from "@codemirror/view";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { withRangeRects } from "@/test/layout";
import { readVocabulary, runCypher } from "../../../../dev/river-cypher-fixture";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import type { CypherPanelProps } from "./contract";
import CypherPanel from "./cypher-panel";
import { sentenceParts, TEMPLATES } from "./templates";

const NAMES = readVocabulary({ target: RIVER_DOMAIN });
const checked = (query: string) =>
  runCypher({ target: RIVER_DOMAIN, query, check: true }).problem ?? null;

// jsdom lays nothing out; the editor asks where its text is to place the list.
let restore = () => {};
beforeEach(() => {
  restore = withRangeRects();
});
afterEach(() => {
  cleanup();
  vi.doUnmock("@codemirror/autocomplete");
  vi.resetModules();
  restore();
});

const spies = () => ({
  onRun: vi.fn(),
  onLeave: vi.fn(),
  check: vi.fn(async (query: string) => checked(query)),
  titles: vi.fn(async (text: string, collection?: boolean) =>
    [
      { title: "O'Brien", where: "Notes", collection: false },
      { title: "Harbor walk", where: "Notes › Journal", collection: false },
      { title: "O'Brien's papers", where: "tgdrive", collection: true },
      { title: "Harbor", where: "tgdrive", collection: true },
    ].filter(
      (one) =>
        one.title.toLowerCase().includes(text.toLowerCase()) &&
        (collection === undefined || one.collection === collection),
    ),
  ),
});

function Bar({
  start = "",
  Panel = CypherPanel,
  ...props
}: Partial<CypherPanelProps> & { start?: string; Panel?: typeof CypherPanel }) {
  const [query, setQuery] = useState(start);
  return (
    <section aria-label="Every drive">
      <Panel
        {...spies()}
        running={null}
        onEverywhere={() => {}}
        problem={null}
        vocabulary={NAMES}
        {...props}
        query={query}
        onChange={(text) => {
          setQuery(text);
          props.onChange?.(text);
        }}
      />
      <button type="button">After</button>
    </section>
  );
}

function editor(): EditorView {
  const dom = document.querySelector<HTMLElement>(".cm-editor");
  const view = dom && EditorView.findFromDOM(dom);
  if (!view) throw new Error("no editor");
  return view;
}

async function opened(props: Parameters<typeof Bar>[0] = {}) {
  const with_ = { ...spies(), ...props };
  render(<Bar {...with_} />);
  await waitFor(() => editor());
  return with_;
}

const text = () => editor().state.doc.toString();
const line = () => document.querySelector(".cypher-line")?.textContent ?? "";
const press = (key: string, more: object = {}) =>
  fireEvent.keyDown(editor().contentDOM, { key, code: key, ...more });

/** Letter by letter, at the cursor. */
async function type(words: string) {
  for (const letter of words) {
    await act(async () => {
      const view = editor();
      view.dispatch({ ...view.state.replaceSelection(letter), userEvent: "input.type" });
    });
  }
}

/** The list once it is open and takes keys. */
async function offers() {
  await waitFor(() => expect(completionStatus(editor().state)).toBe("active"));
  return currentCompletions(editor().state).map(({ label }) => label);
}

const choose = (label: string, words: string) => {
  const list = screen.getByRole<HTMLSelectElement>("combobox", { name: label });
  const option = [...list.options].find((one) => one.text === words);
  if (option === undefined) throw new Error(`no ${words} in ${label}`);
  fireEvent.change(list, { target: { value: option.value } });
};

describe("templates", () => {
  const says = (id: string) => {
    const template = TEMPLATES.find((one) => one.id === id);
    if (template === undefined) throw new Error(id);
    return sentenceParts(template)
      .map((part) => part.text)
      .join("");
  };

  it.each<[string, string, string]>([
    ["linked-from", "other.name = 'O\\'Brien'", "Files linked from O'Brien"],
    ["links-to", "file.name = 'O\\'Brien'", "What links to O'Brien"],
    [
      "everything-in",
      "{name: 'O\\'Brien\\'s papers'}",
      "Everything in O'Brien's papers, at any depth",
    ],
    ["fullest-folders", "count(file) AS files", "Folders holding the most files"],
    [
      "tagged",
      `{text: '${NAMES.tags[0].text}'}`,
      `Everything tagged #${NAMES.tags[0].text} and what it links to`,
    ],
    ["no-links", "NOT EXISTS { MATCH (note)-[:links_to]-() }", "Notes with no links at all"],
    [
      "connected",
      "(one {name: 'O\\'Brien'}), (two {name: 'O\\'Brien'})",
      "How O'Brien and O'Brien are connected",
    ],
    ["same-meaning", "search.meaning('fog', 25)", "What means the same as fog, and its folder"],
    ["property-is", "file.name = 'O\\'Brien'", "Files whose name is O'Brien"],
    ["changed", "{name: 'O\\'Brien\\'s papers'}", "What changed most recently in O'Brien's papers"],
    [
      "tags-together",
      `{text: '${NAMES.tags[0].text}'}`,
      `Tags used together with #${NAMES.tags[0].text}`,
    ],
    ["most-linked", "count(other) AS files", "The most linked files"],
  ])("%s is picked, filled from its lists and run with its sentence", async (id, has, sentence) => {
    const { onRun } = await opened();
    fireEvent.click(screen.getByRole("button", { name: says(id) }));
    const blanks = TEMPLATES.find((one) => one.id === id)?.takes ?? [];
    for (const takes of blanks) {
      if (takes === "words") {
        await type("fog");
        continue;
      }
      expect((await offers()).length).toBeGreaterThan(0);
      // The next blank is selected, its own list open.
      press("Enter");
      await act(async () => {});
    }
    press("Enter", { ctrlKey: true, keyCode: 13 });
    expect(onRun).toHaveBeenCalledExactlyOnceWith(text(), sentence);
    expect(text()).toContain(has);
    expect(checked(text())).toBeNull();
  });

  it("moves between its blanks with Tab and Shift Tab, and leaves the field after the last", async () => {
    await opened();
    fireEvent.click(screen.getByRole("button", { name: says("connected") }));
    const selected = () => {
      const { from, to } = editor().state.selection.main;
      return editor().state.sliceDoc(from, to);
    };
    await waitFor(() => expect(selected()).toBe("this"));
    await offers();
    press("Escape");
    expect(press("Tab")).toBe(false);
    expect(selected()).toBe("that");
    await offers();
    press("Escape");
    expect(press("Tab", { shiftKey: true })).toBe(false);
    expect(selected()).toBe("this");
    press("Escape");
    press("Tab");
    press("Escape");
    // Past the last blank Tab is the browser's: no trap.
    expect(press("Tab")).toBe(true);
  });

  it("goes to a blank that is not filled instead of running it", async () => {
    const { onRun, check } = await opened();
    fireEvent.click(screen.getByRole("button", { name: says("linked-from") }));
    await offers();
    press("Escape");
    fireEvent.click(screen.getByRole("button", { name: /^Run/ }));
    expect(onRun).not.toHaveBeenCalled();
    expect(line()).toBe("Choose a file first.");
    expect(document.activeElement).toBe(editor().contentDOM);
    // A blank is not a mistake: nothing was checked.
    expect(check).not.toHaveBeenCalled();
  });

  it("keeps the question whole when Enter is pressed in a blank with no list", async () => {
    const { onRun } = await opened();
    fireEvent.click(screen.getByRole("button", { name: says("same-meaning") }));
    const before = text();
    press("Enter", { keyCode: 13 });
    expect(text()).toBe(before);
    expect(onRun).not.toHaveBeenCalled();
    await type("fog");
    press("Enter", { keyCode: 13 });
    expect(onRun).toHaveBeenCalledTimes(1);
  });

  it("runs a number typed between the quotes as the number it is", async () => {
    const start = "MATCH (file:Resource)\nWHERE file.pages = '57'\nRETURN file\nORDER BY file.name";
    const { onRun } = await opened({ start });
    press("Enter", { ctrlKey: true, keyCode: 13 });
    expect(onRun).toHaveBeenCalledExactlyOnceWith(
      start.replace("'57'", "57"),
      "Files whose pages is 57",
    );
    expect(text()).toBe(start.replace("'57'", "57"));
  });

  it("starts at its first blank when the question came with the panel", async () => {
    await opened({
      start:
        "MATCH (thing)-[:links_to]->(file:Resource)\nWHERE file.name = 'a note'\nRETURN DISTINCT thing\nORDER BY file.name".replace(
          "ORDER BY file",
          "ORDER BY thing",
        ),
    });
    expect(await offers()).toEqual(["O'Brien", "Harbor walk"]);
  });

  it("offers the questions in an empty field, under the clauses", async () => {
    await opened();
    editor().focus();
    press(" ", { ctrlKey: true, keyCode: 32 });
    const names = await offers();
    expect(names.slice(0, 1)).toEqual(["MATCH"]);
    expect(names).toContain("Files linked from a note");
  });
});

describe("the builder", () => {
  it("writes the query from its choices, and leaves a hand's query alone until it is told", async () => {
    const { onRun } = await opened();
    choose("What to find", "folders");
    fireEvent.click(screen.getByRole("button", { name: "+ that" }));
    fireEvent.click(screen.getByRole("button", { name: "+ where" }));
    const value = screen.getByRole("combobox", { name: "Value of folder name" });
    expect(document.activeElement).toBe(value);
    fireEvent.change(value, { target: { value: "Harbor" } });
    choose("What to show", "how many of each");
    const query = `MATCH (folder:Collection)-[:contains]->(file:Resource)
WHERE toLower(folder.name) CONTAINS toLower('Harbor')
RETURN folder, count(file) AS files
ORDER BY files DESC
LIMIT 25`;
    expect(text()).toBe(query);
    fireEvent.keyDown(value, { key: "Enter" });
    expect(onRun).toHaveBeenCalledExactlyOnceWith(
      query,
      "Folders that contain files where folder name contains “Harbor”, how many of each",
    );

    await act(async () => {
      editor().dispatch({
        changes: { from: query.length, insert: "0 // enough" },
        userEvent: "input",
      });
    });
    expect(screen.getByText("Written by hand")).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: "What to find" })).toBeNull();
    expect(text()).toBe(`${query}0 // enough`);
    fireEvent.click(screen.getByRole("button", { name: "Start again here" }));
    expect(text()).toBe("");
    expect(document.activeElement).toBe(screen.getByRole("combobox", { name: "What to find" }));
    // And it was one step: undo brings the hand's query back.
    editor().focus();
    press("z", { ctrlKey: true, keyCode: 90 });
    expect(text()).toBe(`${query}0 // enough`);
  });

  it("keeps the focus on the first choice, made by key", async () => {
    await opened();
    const list = screen.getByRole("combobox", { name: "What to find" });
    list.focus();
    choose("What to find", "folders");
    expect(document.activeElement).toBe(screen.getByRole("combobox", { name: "What to find" }));
    expect(document.activeElement).toHaveValue("Collection");
  });

  it("keeps the focus in the sentence when a choice takes away what had it", async () => {
    await opened({
      start:
        "MATCH (file:Resource)\nWHERE toLower(file.name) CONTAINS toLower('a')\nRETURN file\nORDER BY file.name",
    });
    const value = screen.getByRole("combobox", { name: "Value of name" });
    value.focus();
    // What it is now needs no value: the field is drawn no more.
    choose("How it compares", "is set");
    expect(value.isConnected).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole("combobox", { name: "What to find" }));
  });

  it("never lets the focus fall when what had it goes", async () => {
    await opened({ start: "MATCH (folder:Collection)\nRETURN folder\nORDER BY folder.name" });
    fireEvent.click(screen.getByRole("button", { name: "+ that" }));
    expect(document.activeElement).toHaveAccessibleName("To what");
    fireEvent.click(screen.getByRole("button", { name: "Remove this step" }));
    expect(document.activeElement).toHaveAccessibleName("+ where");
  });

  it("leaves a word being composed alone", async () => {
    const { onRun, onLeave } = await opened({
      start: "MATCH (folder:Collection)\nRETURN folder\nORDER BY folder.name",
    });
    fireEvent.click(screen.getByRole("button", { name: "+ where" }));
    const value = screen.getByRole("combobox", { name: /Value of/ });
    fireEvent.keyDown(value, { key: "Enter", isComposing: true });
    fireEvent.keyDown(value, { key: "Escape", isComposing: true });
    expect(onRun).not.toHaveBeenCalled();
    expect(onLeave).not.toHaveBeenCalled();
  });

  it("offers a value's own names, and takes the one chosen by key", async () => {
    await opened({ start: "MATCH (folder:Collection)\nRETURN folder\nORDER BY folder.name" });
    fireEvent.click(screen.getByRole("button", { name: "+ where" }));
    const value = screen.getByRole("combobox", { name: /Value of/ });
    const list = await screen.findByRole("listbox", { name: /Value of/ });
    expect(
      within(list)
        .getAllByRole("option")
        .map((one) => one.textContent),
    ).toEqual(["O'Brien's papers tgdrive", "Harbor tgdrive"]);
    fireEvent.keyDown(value, { key: "ArrowDown" });
    fireEvent.keyDown(value, { key: "Enter" });
    expect(value).toHaveValue("O'Brien's papers");
    expect(text()).toContain("CONTAINS toLower('O\\'Brien\\'s papers')");
    expect(screen.queryByRole("listbox", { name: /Value of/ })).toBeNull();
  });
});

it("puts the name that says what was typed first, whatever the search ranked", async () => {
  const named = (title: string) => ({ title, where: "", collection: false });
  const titles = vi.fn(async () => [
    named("Harbor log"),
    named("Winter costs"),
    named("Harbor walk"),
  ]);
  await opened({ titles });
  await type("MATCH (f:Resource) WHERE f.name = 'harbor w");
  expect(await offers()).toEqual(["Harbor walk", "Harbor log", "Winter costs"]);
});

describe("a list that is read again after the last letter", () => {
  const slow = (wait = 60) => {
    const { titles } = spies();
    return vi.fn(async (...asked: Parameters<typeof titles>) => {
      await new Promise((done) => setTimeout(done, wait));
      return titles(...asked);
    });
  };
  /** A question's blank with its list on the screen, and `har` typed so that it is asked again. */
  const asked = async () => {
    const made = await opened({ titles: slow() });
    fireEvent.click(screen.getByRole("button", { name: "Files linked from a note" }));
    expect(await offers()).toEqual(["O'Brien", "Harbor walk"]);
    await type("har");
    expect(completionStatus(editor().state)).toBe("pending");
    expect(document.querySelector(".cm-tooltip-autocomplete")).not.toBeNull();
    return made;
  };
  const settled = () => waitFor(() => expect(completionStatus(editor().state)).toBeNull());

  it("gives Enter what is marked in it, and runs nothing half-typed", async () => {
    const { onRun } = await asked();
    press("Enter", { keyCode: 13 });
    await settled();
    expect(text()).toContain("other.name = 'Harbor walk'");
    expect(onRun).not.toHaveBeenCalled();
  });

  it("gives Tab the same", async () => {
    await asked();
    expect(press("Tab", { keyCode: 9 })).toBe(false);
    await settled();
    expect(text()).toContain("other.name = 'Harbor walk'");
  });

  it("moves in it with Down and Up, and stays in the field", async () => {
    const { onLeave } = await opened({ start: "MATCH (n:Resource) WHERE n.", titles: slow() });
    editor().focus();
    press(" ", { ctrlKey: true, keyCode: 32 });
    await offers();
    await type("s");
    expect(completionStatus(editor().state)).toBe("pending");
    press("ArrowDown", { keyCode: 40 });
    await offers();
    await waitFor(() => expect(selectedCompletion(editor().state)?.label).toBe("started"));
    await type("t");
    press("ArrowUp", { keyCode: 38 });
    expect(await offers()).toEqual(["status", "started"]);
    expect(onLeave).not.toHaveBeenCalled();
  });

  it("is let go by the next letter", async () => {
    await asked();
    press("Enter", { keyCode: 13 });
    await type("b");
    expect(await offers()).toEqual(["Harbor walk"]);
    expect(text()).toContain("other.name = 'harb'");
  });
});

describe("while typing", () => {
  it("underlines a kind there is not and corrects it", async () => {
    await opened();
    await type("MATCH (n:Folders) RETURN n");
    await waitFor(() => expect(line()).toContain("No kind is called Folders here"));
    await waitFor(() =>
      expect(document.querySelector(".cypher-wrong")?.textContent).toBe("Folders"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Use Collection" }));
    expect(text()).toBe("MATCH (n:Collection) RETURN n");
    expect(document.querySelector(".cypher-wrong")).toBeNull();
    expect(document.activeElement).toBe(editor().contentDOM);
    await waitFor(() => expect(line()).toBe(""));
  });

  it("says nothing of the word the cursor is in", async () => {
    const { check } = await opened({ start: "MATCH (n:Folders) RETURN n" });
    editor().focus();
    act(() => editor().dispatch({ selection: { anchor: "MATCH (n:Fold".length } }));
    await waitFor(() => expect(check).toHaveResolved());
    await act(async () => {});
    expect(line()).toBe("");
    act(() => editor().dispatch({ selection: { anchor: 0 } }));
    expect(line()).toContain("No kind is called Folders here");
  });

  it("takes a half-written query for what it is", async () => {
    await opened();
    await type("MATCH (n");
    await waitFor(() => expect(line()).toBe("Not finished yet"));
    expect(document.querySelector(".cypher-wrong")).toBeNull();
  });

  it("asks once the person stops, and drops an answer that comes too late", async () => {
    const answers: ((problem: ReturnType<typeof checked>) => void)[] = [];
    const check = vi.fn(
      () => new Promise<ReturnType<typeof checked>>((done) => answers.push(done)),
    );
    await opened({ check });
    await type("MATCH (n:X) ");
    await waitFor(() => expect(check).toHaveBeenCalledTimes(1));
    await type("RETURN n");
    await waitFor(() => expect(check).toHaveBeenCalledTimes(2));
    expect(check).toHaveBeenLastCalledWith("MATCH (n:X) RETURN n");
    await act(async () => {
      answers[1](null);
      answers[0]({ message: "Late.", start: 9, end: 10, unfinished: false, replacement: null });
    });
    expect(line()).toBe("");
  });

  it("refuses to write in the search's own words", async () => {
    await opened({ start: "MATCH (n) DELETE n" });
    await waitFor(() =>
      expect(line()).toBe("A query here only reads the graph: DELETE would change something."),
    );
  });

  it("shows what was wrong with the query last run at once, as an alert", async () => {
    const problem = { message: "Stopped.", start: 0, end: 5, unfinished: false, replacement: null };
    await opened({ start: "MATCH (n) RETURN n", problem });
    expect(screen.getByRole("alert")).toHaveTextContent("Stopped.");
  });

  it("writes the word just finished in capitals, and runs the rest as it was written", async () => {
    const { onRun } = await opened();
    await type("match (n) return n order by n.name desc");
    expect(text()).toBe("MATCH (n) RETURN n ORDER BY n.name desc");
    press("Enter", { ctrlKey: true, keyCode: 13 });
    expect(onRun).toHaveBeenCalledExactlyOnceWith("MATCH (n) RETURN n ORDER BY n.name desc", null);
  });

  it.each([
    ["text over lines", "MATCH (n) WHERE n.name = 'two\nmatch and where\nlines' RETURN n"],
    ["a name spelled like a word", "MATCH (n) RETURN [end IN n.tags | end] AS all"],
    ["another's hand", "match (n) where n.a = 1 return n"],
  ])("changes nothing of %s that it did not see typed", async (_, start) => {
    const { onRun } = await opened({ start });
    press("Enter", { ctrlKey: true, keyCode: 13 });
    expect(onRun).toHaveBeenCalledExactlyOnceWith(start, null);
    // Nor when one goes on writing behind it.
    act(() => editor().dispatch({ selection: { anchor: start.length } }));
    await type(" limit 5");
    expect(text()).toBe(`${start} LIMIT 5`);
  });

  it("starts a new line with Enter after a whole word, though the list still names it", async () => {
    await opened();
    await type("MATCH (n) return");
    expect((await offers())[0]).toBe("RETURN");
    // Once the list has stood there a while, too.
    await act(() => new Promise((done) => setTimeout(done, 120)));
    press("Enter", { keyCode: 13 });
    expect(text()).toBe("MATCH (n) RETURN\n");
    await type("n");
    expect((await offers())[0]).toBe("n");
    press("Enter", { keyCode: 13 });
    expect(text()).toBe("MATCH (n) RETURN\nn\n");
  });

  it("completes a value whole, and what follows it goes on", async () => {
    await opened();
    await type("MATCH (n:Resource) WHERE n.status = ");
    expect(await offers()).toEqual(["final", "draft", "sent"]);
    press("ArrowDown", { keyCode: 40 });
    press("Enter", { keyCode: 13 });
    expect(text()).toBe("MATCH (n:Resource) WHERE n.status = 'draft'");
  });
});

describe("names in the drives", () => {
  it("writes a clicked name where the cursor is and gives the field the focus", async () => {
    await opened({ start: "MATCH (file:Resource)\nRETURN file" });
    fireEvent.click(screen.getByRole("button", { name: /^:contains/ }));
    expect(text()).toBe("MATCH (file:Resource)<-[:contains]-(folder:Collection)\nRETURN file");
    expect(document.activeElement).toBe(editor().contentDOM);
  });

  it("is one stop for Tab, walked with the arrows, and opens the rest of a group in place", async () => {
    await opened();
    const names = screen.getByRole("region", { name: "In these drives" });
    const stops = () =>
      within(names)
        .getAllByRole("button")
        .filter((one) => one.tabIndex === 0);
    expect(stops()).toHaveLength(1);
    stops()[0].focus();
    fireEvent.keyDown(stops()[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(within(names).getAllByRole("button")[1]);
    const more = within(names).getByRole("button", { name: /more properties/ });
    fireEvent.click(more);
    const properties = within(names).getByRole("list", { name: "Properties" });
    expect(document.activeElement).toBe(within(properties).getAllByRole("button")[5]);
  });
});

describe("leaving, and nothing to help with", () => {
  it("closes its own list first, then leaves by Escape; Down leaves only from the last line", async () => {
    const { onLeave } = await opened({ start: "MATCH (n)\nRETURN " });
    editor().focus();
    press(" ", { ctrlKey: true, keyCode: 32 });
    await offers();
    press("Escape");
    expect(completionStatus(editor().state)).toBeNull();
    expect(onLeave).not.toHaveBeenCalled();
    press("Escape");
    expect(onLeave).toHaveBeenLastCalledWith("bar");
    act(() => editor().dispatch({ selection: { anchor: 0 } }));
    press("ArrowDown", { keyCode: 40 });
    expect(onLeave).toHaveBeenCalledTimes(1);
    act(() => editor().dispatch({ selection: { anchor: text().length } }));
    press("ArrowDown", { keyCode: 40 });
    expect(onLeave).toHaveBeenLastCalledWith("answer");
    // From anything under the field, too.
    fireEvent.keyDown(screen.getByRole("button", { name: "Start again here" }), { key: "Escape" });
    expect(onLeave).toHaveBeenCalledTimes(3);
  });

  it("waits for the names, and says when there are none", async () => {
    await opened({ vocabulary: null });
    expect(screen.getByText("Reading the names in your drives…")).toBeInTheDocument();
    cleanup();
    const nothing = {
      kinds: [],
      relations: [],
      joins: [],
      properties: [],
      tags: [],
      functions: [],
    };
    await opened({ vocabulary: nothing });
    expect(screen.getByText(/no names to offer/)).toBeInTheDocument();
  });

  it("goes on in the plain field when the editor cannot be loaded", async () => {
    // As when its chunk is not to be had: the import itself fails.
    vi.doMock("@codemirror/autocomplete", () => {
      throw new Error("offline");
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const { onRun, onLeave } = { onRun: vi.fn(), onLeave: vi.fn() };
    render(<Bar onRun={onRun} onLeave={onLeave} />);
    await act(() => new Promise((done) => setTimeout(done, 50)));
    const field = screen.getByRole("textbox", { name: "Cypher query" });
    fireEvent.change(field, { target: { value: "match (n:Folders) return n" } });
    await waitFor(() => expect(line()).toContain("No kind is called Folders here"));
    fireEvent.click(screen.getByRole("button", { name: "Use Collection" }));
    expect(field).toHaveValue("match (n:Collection) return n");
    // The button is gone, and the cursor is after what it wrote.
    expect(document.activeElement).toBe(field);
    expect((field as HTMLTextAreaElement).selectionStart).toBe("match (n:Collection".length);
    fireEvent.keyDown(field, { key: "Enter", ctrlKey: true });
    expect(onRun).toHaveBeenCalledExactlyOnceWith("match (n:Collection) return n", null);
    fireEvent.click(screen.getByRole("button", { name: "Folders holding the most files" }));
    expect(field).toHaveValue(
      "MATCH (folder:Collection)-[:contains]->(file:Resource)\nRETURN folder, count(file) AS files\nORDER BY files DESC\nLIMIT 25",
    );
    // A blank is no more to be run here than in the editor.
    fireEvent.click(screen.getByRole("button", { name: "What links to a note" }));
    const plain = field as HTMLTextAreaElement;
    const selected = () => plain.value.slice(plain.selectionStart, plain.selectionEnd);
    expect(document.activeElement).toBe(field);
    expect(selected()).toBe("a note");
    plain.setSelectionRange(0, 0);
    fireEvent.click(screen.getByRole("button", { name: /^Run/ }));
    expect(onRun).toHaveBeenCalledTimes(1);
    expect(selected()).toBe("a note");
    expect(line()).toBe("Choose a file first.");
    fireEvent.keyDown(field, { key: "Escape" });
    expect(onLeave).toHaveBeenLastCalledWith("bar");
  });
});

describe("for everybody", () => {
  const violations = async () => {
    const found = await axe.run(screen.getByRole("region", { name: "Every drive" }), {
      resultTypes: ["violations"],
    });
    return found.violations.map(({ id, nodes }) => [id, nodes[0]?.html]);
  };

  it("has no violation, empty, with its list open, with a sentence and with a mistake", async () => {
    await opened();
    expect(await violations()).toEqual([]);
    choose("What to find", "files");
    fireEvent.click(screen.getByRole("button", { name: "+ where" }));
    await screen.findByRole("listbox", { name: /Value of/ });
    expect(await violations()).toEqual([]);
    cleanup();
    await opened({ start: "MATCH (n:Folders) RETURN " });
    editor().focus();
    press(" ", { ctrlKey: true, keyCode: 32 });
    await offers();
    const field = screen.getByRole("combobox", { name: "Cypher query" });
    expect(field).toHaveAttribute("aria-expanded", "true");
    expect(field).toHaveAttribute("aria-activedescendant");
    await waitFor(() =>
      expect(field).toHaveAccessibleDescription(/No kind is called Folders here/),
    );
    expect(await violations()).toEqual([]);
  });
});
