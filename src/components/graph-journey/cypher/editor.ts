/**
 * The CodeMirror half of the panel (JS/AD-7): colours, brackets, completion, blanks and keys.
 *
 * Every `@codemirror/*` value comes from the `import()` in {@link mountCypherEditor}, as in
 * `viewers/text-editor-host.ts`: the journey's chunk holds none of it, and when it cannot be
 * loaded the panel's plain field goes on working.
 */
import type { Completion as Option } from "@codemirror/autocomplete";
import type { StateEffect } from "@codemirror/state";
import type { DecorationSet, EditorView } from "@codemirror/view";
import { logFailure } from "@/lib/failure";
import { NO_TEXT_SUBSTITUTION_ATTRIBUTES } from "@/lib/text-entry";
import { NOTHING_TO_KEEP } from "@/lib/typed-fields";
import { completeAt, type Offer } from "./complete";
import type { CypherTitle, CypherVocabulary } from "./contract";
import { type Edit, inks, quote } from "./language";
import { capitalAt } from "./place";
import { roomOf } from "./room";
import { type Blank, insideBlank } from "./templates";

export interface CypherEditorOptions {
  parent: HTMLElement;
  /** What the completion list floats in and never leaves. */
  floats: HTMLElement;
  text: string;
  label: string;
  /** The id of the sentence under the field. */
  describedBy: string;
  onChange(text: string): void;
  /** The cursor moved, or the field lost the focus (`null`). */
  onCursor(at: number | null): void;
  onRun(): void;
  onLeave(to: "answer" | "bar"): void;
  vocabulary(): CypherVocabulary | null;
  titles(text: string, collection?: boolean): Promise<CypherTitle[]>;
  /** The blanks `text` has, as it stands. */
  blanks(text: string): readonly Blank[];
  /** Questions offered in an empty field. */
  templates(): Offer[];
}

export interface CypherEditor {
  /** Take `text` from outside; the person can undo it when `theirs`. */
  set(text: string, theirs?: boolean): void;
  /** Write as the person would, and select `from` to `to` of what is there then. */
  write(edits: readonly Edit[], from: number, to?: number): void;
  /** Select the first blank not filled, or none; its completion opens. */
  fill(): boolean;
  /** The text as it stands. */
  text(): string;
  /** Look for blanks again: the names a question is read by have changed. */
  redraw(): void;
  /** Underline these words, or none. */
  mark(range: { from: number; to: number } | null): void;
  complete(): void;
  cursor(): number;
  focus(): void;
  destroy(): void;
  view: EditorView;
}

/** The mark before an offer. */
const GLYPHS: Record<Offer["is"], string> = {
  template: "?",
  clause: "C",
  operator: "O",
  kind: "K",
  relation: "R",
  property: "P",
  value: "V",
  tag: "#",
  title: "N",
  variable: "X",
  function: "F",
};

const logTitles = logFailure("cypher.titles");

interface OfferOption extends Option {
  offer: Offer;
}
const offerOf = (option: Option) => (option as OfferOption).offer;

const titleOffer = ({ title, where, collection }: CypherTitle): Offer => ({
  is: "title",
  name: title,
  words: `${collection ? "folder" : "file"}${where ? ` in ${where}` : ""}`,
  count: null,
  insert: quote(title),
});

export async function mountCypherEditor(options: CypherEditorOptions): Promise<CypherEditor> {
  const [
    { EditorState, Prec, StateEffect, StateField, Transaction },
    { Decoration, EditorView, keymap, tooltips },
    { defaultKeymap, history, historyKeymap, insertNewlineAndIndent, isolateHistory },
    auto,
  ] = await Promise.all([
    import("@codemirror/state"),
    import("@codemirror/view"),
    import("@codemirror/commands"),
    import("@codemirror/autocomplete"),
  ]);

  // ── Colours ─────────────────────────────────────────────────────────────

  const markEffect = StateEffect.define<{ from: number; to: number } | null>();
  /** The vocabulary came, so the same text may have blanks now. */
  const redraw = StateEffect.define<null>();
  const colours = (text: string): DecorationSet =>
    Decoration.set(
      [
        ...inks(text).map(({ from, to, ink }) =>
          Decoration.mark({ class: `cypher-${ink}` }).range(from, to),
        ),
        ...options.blanks(text).map(({ from, to, filled }) =>
          Decoration.mark({
            class: "cypher-blank",
            attributes: { "data-filled": `${filled}` },
          }).range(from, to),
        ),
      ],
      true,
    );
  const coloured = StateField.define<DecorationSet>({
    create: (state) => colours(state.doc.toString()),
    update: (now, tr) =>
      tr.docChanged || tr.effects.some((effect) => effect.is(redraw))
        ? colours(tr.newDoc.toString())
        : now,
    provide: (field) => EditorView.decorations.from(field),
  });
  const marked = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(now, tr) {
      for (const effect of tr.effects as StateEffect<unknown>[]) {
        if (!effect.is(markEffect)) continue;
        const { from, to } = effect.value ?? { from: 0, to: 0 };
        const end = Math.min(to, tr.newDoc.length);
        return from < end
          ? Decoration.set([Decoration.mark({ class: "cypher-wrong" }).range(from, end)])
          : Decoration.none;
      }
      return tr.docChanged ? Decoration.none : now;
    },
    provide: (field) => EditorView.decorations.from(field),
  });

  // ── Blanks ──────────────────────────────────────────────────────────────

  const text = () => view.state.doc.toString();
  const select = (blank: Blank) => {
    const { from, to } = insideBlank(text(), blank);
    // The head at the start: what is typed there so far is nothing, so every name is offered.
    const selection = { anchor: to, head: from };
    view.dispatch({ selection, userEvent: "select", scrollIntoView: true });
    view.focus();
    auto.startCompletion(view);
  };
  const blankAt = (blanks: readonly Blank[]) => {
    const { from, to } = view.state.selection.main;
    return blanks.findIndex((blank) => blank.from <= from && to <= blank.to);
  };
  /** To the blank `by` away; past the last one the key is the browser's. */
  const step = (by: 1 | -1) => {
    const blanks = options.blanks(text());
    const at = blankAt(blanks);
    const head = view.state.selection.main.head;
    const next =
      at >= 0
        ? blanks[at + by]
        : by > 0
          ? blanks.find(({ from }) => from >= head)
          : [...blanks].reverse().find(({ to }) => to <= head);
    if (next === undefined) return false;
    select(next);
    return true;
  };
  const fill = () => {
    const next = options.blanks(text()).find(({ filled }) => !filled);
    if (next !== undefined) select(next);
    return next !== undefined;
  };

  // ── Completion ──────────────────────────────────────────────────────────

  const apply = (target: EditorView, option: Option, from: number, to: number) => {
    const offer = offerOf(option);
    const after = target.state.sliceDoc(to, to + 1);
    let { insert } = offer;
    if (after === "(") insert = insert.replace(/\(\)$/, "");
    if (/\s/.test(after)) insert = insert.trimEnd();
    const inBlank = blankAt(options.blanks(text())) >= 0;
    const cursor = from + Math.min(offer.cursor ?? insert.length, insert.length);
    target.dispatch({
      changes: { from, to, insert },
      selection: { anchor: cursor },
      annotations: auto.pickedCompletion.of(option),
      userEvent: "input.complete",
      scrollIntoView: true,
    });
    // A question picked, or one of its blanks filled: on to the next one.
    if (offer.is === "template" || inBlank) queueMicrotask(fill);
  };
  const optionOf = (offer: Offer): OfferOption => ({
    label: offer.name,
    detail: offer.words,
    apply,
    offer,
  });

  const completion = auto.autocompletion({
    icons: false,
    activateOnTypingDelay: 20,
    // What is on the screen is what a key takes, at once.
    interactionDelay: 0,
    maxRenderedOptions: 60,
    activateOnCompletion: (option) => offerOf(option).more === true,
    addToOptions: [
      {
        position: 10,
        render: (option) => {
          const glyph = document.createElement("span");
          glyph.className = "cypher-glyph";
          glyph.setAttribute("aria-hidden", "true");
          glyph.textContent = GLYPHS[offerOf(option).is];
          return glyph;
        },
      },
      {
        position: 90,
        render: (option) => {
          const { count } = offerOf(option);
          if (count === null) return null;
          const many = document.createElement("span");
          many.className = "cypher-count";
          many.textContent = count.toLocaleString("en");
          return many;
        },
      },
    ],
    optionClass: (option) => `cypher-is-${offerOf(option).is}`,
    override: [
      async (context) => {
        const query = context.state.doc.toString();
        // A blank is selected from its end: its head is where the name is asked for.
        const { from, to, offers, titles, opens } = completeAt(
          query,
          context.pos,
          options.vocabulary(),
          context.state.selection.main.to,
        );
        if (!context.explicit && !opens) return null;
        const named =
          titles &&
          (await options.titles(titles.text, titles.collection ?? undefined).catch((error) => {
            logTitles(error);
            return [];
          }));
        if (context.aborted) return null;
        const all = [...(named ?? []).map(titleOffer), ...offers];
        if (query.trim() === "") all.push(...options.templates());
        if (all.length === 0) return null;
        return { from, to, options: all.map(optionOf), filter: false };
      },
    ],
  });

  // ── Keys ────────────────────────────────────────────────────────────────

  const open = () => auto.completionStatus(view.state) === "active";
  const onLastRow = () => {
    const { doc, selection } = view.state;
    if (!selection.main.empty || doc.lineAt(selection.main.head).number < doc.lines) return false;
    // A last line that is wrapped has rows of its own.
    const [here, end] = [view.coordsAtPos(selection.main.head), view.coordsAtPos(doc.length)];
    return here === null || end === null || end.top < here.bottom;
  };
  const leave = (to: "answer" | "bar") => {
    options.onLeave(to);
    return true;
  };
  /**
   * A key for a list that is on the screen and being read again, after the last letter: it waits
   * for what is marked then. One pressed meanwhile takes its place, and a letter calls it off.
   */
  let waiting: (() => void) | null = null;
  const waits = (key: () => void): boolean => {
    const shown = options.floats.querySelector(".cm-tooltip-autocomplete") !== null;
    if (!shown || auto.completionStatus(view.state) !== "pending") return false;
    waiting = key;
    return true;
  };
  const down = (): boolean =>
    waits(down) ||
    (open() ? auto.moveCompletionSelection(true)(view) : onLastRow() && leave("answer"));
  const up = (): boolean => waits(up) || (open() && auto.moveCompletionSelection(false)(view));
  // What is marked in the list is what Tab takes; then on to the next blank.
  const tab = (): boolean => waits(tab) || (open() && auto.acceptCompletion(view)) || step(1);
  const enter = (): boolean => {
    if (waits(enter)) return true;
    const option = open() ? auto.selectedCompletion(view.state) : null;
    if (option !== null) {
      // Written already, letter for letter: Enter is a new line then.
      const word = offerOf(option).insert.trimEnd();
      const { head } = view.state.selection.main;
      const written = view.state.sliceDoc(head - word.length, head);
      if (written.toLowerCase() !== word.toLowerCase()) return auto.acceptCompletion(view);
      auto.closeCompletion(view);
    }
    // In a blank a new line would only break the question: Enter runs it, or goes to the blank
    // that is still to be filled.
    if (blankAt(options.blanks(text())) >= 0) {
      options.onRun();
      return true;
    }
    return insertNewlineAndIndent(view);
  };
  const keys = Prec.highest(
    keymap.of([
      {
        key: "Mod-Enter",
        run: () => {
          auto.closeCompletion(view);
          options.onRun();
          return true;
        },
      },
      {
        key: "Escape",
        stopPropagation: true,
        run: () => auto.closeCompletion(view) || leave("bar"),
      },
      { key: "ArrowDown", run: down },
      { key: "ArrowUp", run: up },
      { key: "Tab", run: tab },
      { key: "Shift-Tab", run: () => step(-1) },
      { key: "Enter", run: enter },
    ]),
  );

  /**
   * The word just finished in capitals, in the same step as the letter that finished it. Only what
   * is typed: a query that is pasted, run or opened again stays as somebody wrote it.
   */
  const inCapitals = EditorState.transactionFilter.of((tr) => {
    const typed = /^input(\.type)?$/.test(tr.annotation(Transaction.userEvent) ?? "");
    if (!tr.docChanged || !typed) return tr;
    let at = -1;
    tr.changes.iterChanges((from, to, _, __, inserted) => {
      // One letter that is not of a word, right after one.
      const finishes = from === to && /^[^\p{L}\p{N}_`]/u.test(inserted.toString() || "x");
      at = at === -1 && finishes ? from : -2;
    });
    const word = at > 0 ? capitalAt(tr.newDoc.toString(), at) : null;
    return word === null ? tr : [tr, { changes: word, sequential: true }];
  });

  let theirs = true;
  const view: EditorView = new EditorView({
    parent: options.parent,
    state: EditorState.create({
      doc: options.text,
      selection: { anchor: options.text.length },
      extensions: [
        keys,
        EditorView.lineWrapping,
        EditorView.darkTheme.of(true),
        history(),
        auto.closeBrackets(),
        EditorState.languageData.of(() => [
          { closeBrackets: { brackets: ["(", "[", "{", "'", '"', "`"] } },
        ]),
        completion,
        tooltips({
          parent: options.floats,
          position: "absolute",
          tooltipSpace: () => roomOf(options.floats),
        }),
        inCapitals,
        coloured,
        marked,
        keymap.of([...auto.closeBracketsKeymap, ...historyKeymap, ...defaultKeymap]),
        EditorView.contentAttributes.compute([], () => ({
          ...NO_TEXT_SUBSTITUTION_ATTRIBUTES,
          ...NOTHING_TO_KEEP,
          "aria-label": options.label,
          "aria-describedby": options.describedBy,
        })),
        EditorView.contentAttributes.of((target) => ({
          role: "combobox",
          "aria-expanded": `${auto.completionStatus(target.state) === "active"}`,
        })),
        EditorView.updateListener.of((update) => {
          if (update.docChanged && theirs) options.onChange(update.state.doc.toString());
          if (update.docChanged) waiting = null;
          else if (waiting && auto.completionStatus(update.state) !== "pending") {
            queueMicrotask(waiting);
            waiting = null;
          }
          if (update.selectionSet || update.docChanged || update.focusChanged) {
            options.onCursor(update.view.hasFocus ? update.state.selection.main.head : null);
          }
        }),
      ],
    }),
  });
  // A combobox has no such attribute, and CodeMirror writes it once and never again.
  view.contentDOM.removeAttribute("aria-multiline");

  return {
    set(next, undoable = false) {
      if (text() === next) return;
      theirs = undoable;
      try {
        view.dispatch({
          changes: { from: 0, to: view.state.doc.length, insert: next },
          selection: { anchor: next.length },
          // One step of its own to undo: what a person wrote before it comes back whole.
          annotations: isolateHistory.of("full"),
        });
      } finally {
        theirs = true;
      }
    },
    write(edits, from, to = from) {
      view.dispatch({
        changes: [...edits],
        // The head at the start, as in a blank: nothing is typed there yet.
        selection: { anchor: to, head: from },
        userEvent: "input.complete",
        scrollIntoView: true,
      });
      view.focus();
    },
    fill,
    text,
    redraw: () => view.dispatch({ effects: redraw.of(null) }),
    mark: (range) => view.dispatch({ effects: markEffect.of(range) }),
    complete: () => auto.startCompletion(view),
    cursor: () => view.state.selection.main.head,
    focus: () => view.focus(),
    destroy: () => view.destroy(),
    view,
  };
}
