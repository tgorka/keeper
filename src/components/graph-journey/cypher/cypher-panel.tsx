/**
 * Writing Cypher in the search bar (epic-journey-search, E05-REQ-11, E05-REQ-13, E05-REQ-14): the
 * field, and four ways to fill it — a question with blanks, a sentence of choices, the names in the
 * drives, and typing with completion. Each ends as text in the field, and what the panel says about
 * the query — its blanks, its sentence, the builder's choices — it reads from that text.
 *
 * The bar lays it out: the first part, the field with the sentence under it, stands over the bar's
 * tabs and the rest under them (`below`), and the bar draws its own magnifier and × over the field's
 * corners. So the panel's root may have no box of its own (`display: contents`), and nothing here
 * needs one.
 */
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { logFailure } from "@/lib/failure";
import { usePlatformStore } from "@/lib/stores/platform";
import { NO_TEXT_SUBSTITUTION } from "@/lib/text-entry";
import { Builder } from "./builder";
import { says } from "./complete";
import type { CypherPanelProps } from "./contract";
import { type CypherEditor, mountCypherEditor } from "./editor";
import { type Edit, edited } from "./language";
import { DriveNames, Questions } from "./names";
import { fromQuery, inWords } from "./sentence";
import {
  findTemplate,
  insideBlank,
  offeredTemplates,
  plainValues,
  type Template,
  templateInWords,
  writeTemplate,
} from "./templates";
import { Told } from "./told";
import { useCheck } from "./use-check";
import { writeName } from "./write-name";
import "./cypher.css";
import { NOTHING_TO_KEEP } from "@/lib/typed-fields";

const LABEL = "Cypher query";

export default function CypherPanel(props: CypherPanelProps) {
  const { query, onChange, onRun, running, problem, vocabulary, titles, onLeave, below } = props;
  const line = useId();
  const host = useRef<HTMLDivElement>(null);
  const plain = useRef<HTMLTextAreaElement>(null);
  const editor = useRef<CypherEditor | null>(null);
  const [floats, setFloats] = useState<HTMLDivElement | null>(null);
  const [mounted, setMounted] = useState(false);
  /** Where the cursor is while the field has the focus. */
  const [cursor, setCursor] = useState<number | null>(null);
  /** The query the editor last took from the bar, and what it has told the bar since. */
  const seen = useRef(query);
  const told = useRef<string[]>([]);
  /** Run was pressed with this query's blank still empty. */
  const [waiting, setWaiting] = useState<string | null>(null);
  const linux = usePlatformStore((state) => state.desktop?.chord === "linux");
  const chord = linux ? "Ctrl ↵" : "⌘ ↵";

  const templates = useMemo(() => offeredTemplates(vocabulary), [vocabulary]);
  const read = useMemo(() => findTemplate(query, vocabulary), [query, vocabulary]);
  const sentence = useMemo(
    () => (vocabulary === null ? null : fromQuery(query, vocabulary)),
    [query, vocabulary],
  );
  const blanks = read?.blanks ?? [];
  const unfilled = blanks.find(({ filled }) => !filled);

  const checked = useCheck(unfilled === undefined ? query : null, props.check);
  // Nor while the words at fault are the next ones: what is missing before them is being written.
  const inside =
    checked !== null &&
    cursor !== null &&
    cursor <= checked.end &&
    query.slice(cursor, checked.start).trim() === "";
  const wrong = problem ?? (checked === null || checked.unfinished || inside ? null : checked);

  /** The person's own query, which neither a question nor the builder wrote, is written over. */
  const over = useRef(false);
  /** Text the panel writes for the person: into the editor as theirs, or into the plain field. */
  const write = (text: string) => {
    over.current = read === null && sentence === null;
    if (editor.current !== null) editor.current.set(text, true);
    // At once, for what follows puts the cursor in it.
    else if (text !== query) flushSync(() => onChange(text, over.current));
    over.current = false;
  };

  /** Edits the person asked for by a press, and the cursor in what they wrote. */
  const put = (edits: readonly Edit[], from: number, to = from) => {
    if (editor.current !== null) {
      editor.current.write(edits, from, to);
      return;
    }
    flushSync(() => onChange(edited(query, edits)));
    plain.current?.focus();
    plain.current?.setSelectionRange(from, to);
  };

  /** To the first blank of `text` that is empty. */
  const fill = (text: string) => {
    if (editor.current !== null) {
      editor.current.fill();
      return;
    }
    const blank = findTemplate(text, vocabulary)?.blanks.find(({ filled }) => !filled);
    const inside = blank && insideBlank(text, blank);
    plain.current?.focus();
    if (inside) plain.current?.setSelectionRange(inside.from, inside.to);
  };

  /** Run what is written, or go to what is still missing in it. */
  const run = () => {
    // As the field has it: the last letter may not have come back from the bar yet.
    let text = editor.current?.text() ?? query;
    if (text.trim() === "" || text.trim() === running) return;
    let asked = findTemplate(text, vocabulary);
    if (asked?.blanks.some(({ filled }) => !filled)) {
      fill(text);
      setWaiting(text);
      return;
    }
    if (asked && vocabulary) {
      text = edited(text, plainValues(asked, vocabulary));
      asked = findTemplate(text, vocabulary);
    }
    write(text);
    const built = vocabulary && fromQuery(text, vocabulary);
    onRun(text, asked ? templateInWords(asked) : built && inWords(built, vocabulary));
  };

  /** The drives' names that fit, the ones that say `text` letter for letter first. */
  const named: CypherPanelProps["titles"] = async (text, collection) => {
    const found = await titles(text, collection);
    return found
      .filter((one) => collection === undefined || one.collection === collection)
      .sort((a, b) => says(text, b.title) - says(text, a.title));
  };

  // The editor lives longer than a render: it calls what the last one said.
  const latest = useRef({ ...props, run, templates, named });
  latest.current = { ...props, run, templates, named };

  useEffect(() => {
    if (floats === null || host.current === null) return;
    let live = true;
    const parent = host.current;
    const open = async () => {
      const made = await mountCypherEditor({
        parent,
        floats,
        text: latest.current.query,
        label: LABEL,
        describedBy: line,
        onChange: (text) => {
          told.current.push(text);
          latest.current.onChange(text, over.current);
        },
        onCursor: (at) => setCursor(at),
        onRun: () => latest.current.run(),
        onLeave: (to) => latest.current.onLeave(to),
        vocabulary: () => latest.current.vocabulary,
        titles: (text, collection) => latest.current.named(text, collection),
        blanks: (text) => findTemplate(text, latest.current.vocabulary)?.blanks ?? [],
        templates: () =>
          latest.current.templates.map((template) => ({
            is: "template",
            name: template.sentence.replace(/[‹›]/g, ""),
            words: "",
            count: null,
            insert: writeTemplate(template, latest.current.vocabulary ?? NO_NAMES) ?? "",
          })),
      });
      if (!live) {
        made.destroy();
        return;
      }
      // What was typed while it was loading, and where.
      const field = plain.current;
      seen.current = latest.current.query;
      made.set(seen.current);
      // Shown at once, for what is hidden takes no focus.
      parent.hidden = false;
      if (field !== null && document.activeElement === field) {
        const [anchor, head] = [field.selectionStart, field.selectionEnd];
        made.view.dispatch({ selection: { anchor, head } });
        made.focus();
      } else if (document.activeElement === null || document.activeElement === document.body) {
        made.focus();
      }
      editor.current = made;
      setMounted(true);
    };
    open().catch(logFailure("cypher.editorLoad"));
    return () => {
      live = false;
      editor.current?.destroy();
      editor.current = null;
    };
  }, [floats, line]);

  // A query from outside goes into the editor. One of its own that comes back does not, for the
  // person may have typed on since.
  useEffect(() => {
    if (query === seen.current) return;
    seen.current = query;
    const own = told.current.indexOf(query);
    told.current.splice(0, own < 0 ? told.current.length : own + 1);
    if (own < 0) editor.current?.set(query);
  }, [query]);

  // The names came: the same text may have blanks now.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `vocabulary` decides what is a blank
  useEffect(() => editor.current?.redraw(), [vocabulary]);

  // A question that came with the panel starts at its first blank.
  const started = useRef(false);
  useEffect(() => {
    if (started.current || !mounted || vocabulary === null) return;
    started.current = true;
    // Not when the person is elsewhere, on the bar's tabs say.
    const here = editor.current?.view.hasFocus || document.activeElement === document.body;
    if (here && unfilled !== undefined) editor.current?.fill();
  }, [mounted, vocabulary, unfilled]);

  const markFrom = wrong?.start ?? -1;
  const markTo = wrong?.end ?? -1;
  // biome-ignore lint/correctness/useExhaustiveDependencies: new text drops the mark, so it is put back
  useEffect(() => {
    if (mounted) editor.current?.mark(markFrom < 0 ? null : { from: markFrom, to: markTo });
  }, [mounted, markFrom, markTo, query]);

  const pick = (template: Template) => {
    const text = vocabulary && writeTemplate(template, vocabulary);
    if (!text) return;
    write(text);
    editor.current?.focus();
    fill(text);
  };

  const correct = () => {
    if (wrong?.replacement == null) return;
    const { start: from, end: to, replacement: insert } = wrong;
    put([{ from, to, insert }], from + insert.length);
  };

  const busy = running !== null && running === query.trim();
  const at =
    cursor === null ? -1 : blanks.findIndex(({ from, to }) => from <= cursor && cursor <= to);
  const hint = (): string => {
    if (waiting === query && unfilled) return `Choose ${unfilled.takes} first.`;
    if (query.trim() === "") {
      return "Pick a question, choose words, or type. Ctrl Space shows what fits.";
    }
    if (unfilled) {
      const { takes } = blanks[at] ?? unfilled;
      const how = {
        "a file": "Choose a file: type a few letters of its name.",
        "a folder": "Choose a folder: type a few letters of its name.",
        "a thing": "Choose a file or a folder: type a few letters of its name.",
        words: "Say it in your own words.",
        "a tag": "Choose a tag.",
        "a property": "Choose a property.",
        "a value": "Choose a value.",
      }[takes];
      return `${how}${blanks[Math.max(at, 0) + 1] ? " Tab goes to the next blank." : ""}`;
    }
    if (checked?.unfinished) return "Not finished yet";
    return at >= 0 ? "Enter runs it." : "";
  };

  const help = (
    <div className="cypher-help">
      {vocabulary === null || vocabulary.kinds.length === 0 ? (
        <p className="cypher-reading">
          {vocabulary === null
            ? "Reading the names in your drives…"
            : "These drives have no names to offer. You can still write a query."}
        </p>
      ) : (
        <>
          <Builder
            query={query}
            sentence={sentence}
            fromTemplate={read !== null}
            vocabulary={vocabulary}
            floats={floats}
            titles={named}
            onQuery={write}
            onRun={run}
          />
          <div className="cypher-cols">
            <Questions templates={templates} onPick={pick} />
            <DriveNames
              vocabulary={vocabulary}
              onPick={(named) => {
                const at = editor.current?.cursor() ?? plain.current?.selectionEnd ?? query.length;
                const { edits, from, to } = writeName(query, at, named, vocabulary);
                put(edits, from, to);
                if (named.is === "property") editor.current?.complete();
              }}
            />
          </div>
        </>
      )}
    </div>
  );

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the keys of everything in it
    <div
      className="journey-cypher"
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.nativeEvent.isComposing) return;
        const leaving = event.key === "Escape";
        if (!leaving && !(event.key === "Enter" && (event.ctrlKey || event.metaKey))) return;
        event.preventDefault();
        event.stopPropagation();
        if (leaving) onLeave("bar");
        else run();
      }}
    >
      <div className="cypher-top">
        <div className="cypher-field">
          <div className="cypher-text">
            <div ref={host} hidden={!mounted} />
            {!mounted && (
              <textarea
                {...NOTHING_TO_KEEP}
                ref={plain}
                aria-label={LABEL}
                aria-describedby={line}
                rows={Math.min(10, Math.max(3, query.split("\n").length))}
                {...NO_TEXT_SUBSTITUTION}
                value={query}
                onChange={(event) => onChange(event.target.value)}
                onKeyDown={(event) => {
                  const { value, selectionStart } = event.currentTarget;
                  if (event.key !== "ArrowDown" || event.nativeEvent.isComposing) return;
                  if (value.includes("\n", selectionStart)) return;
                  event.preventDefault();
                  onLeave("answer");
                }}
              />
            )}
            {query === "" && (
              <span className="cypher-placeholder" aria-hidden>
                MATCH …
              </span>
            )}
          </div>
          <button
            type="button"
            className="cypher-run"
            aria-disabled={busy || query.trim() === ""}
            aria-keyshortcuts={linux ? "Control+Enter" : "Meta+Enter"}
            onClick={run}
          >
            {busy ? "Running…" : "Run"}
            <kbd aria-hidden>{chord}</kbd>
          </button>
        </div>
        <div id={line} className="cypher-line" role={problem ? "alert" : "status"}>
          {wrong ? (
            <>
              <span className="cypher-problem">
                <Told text={wrong.message} />
              </span>
              {wrong.narrowed && (
                <button type="button" className="cypher-correct" onClick={props.onEverywhere}>
                  Search everywhere
                </button>
              )}
              {wrong.replacement != null && (
                <button type="button" className="cypher-correct" onClick={correct}>
                  Use {wrong.replacement}
                </button>
              )}
            </>
          ) : (
            <span className="cypher-hint">{hint()}</span>
          )}
        </div>
      </div>
      {below === undefined ? help : below && createPortal(help, below)}
      <div ref={setFloats} className="cypher-floats" />
    </div>
  );
}

const NO_NAMES = { kinds: [], relations: [], joins: [], properties: [], tags: [], functions: [] };
