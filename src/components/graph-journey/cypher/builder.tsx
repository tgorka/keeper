/**
 * The builder (E05-REQ-14): one sentence of choices that is the query. A choice rewrites the query;
 * a query it cannot say is somebody's own, and is left alone until they start again.
 */
import { ChevronDown, X } from "lucide-react";
import { type ReactNode, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { logFailure } from "@/lib/failure";
import { NO_TEXT_SUBSTITUTION } from "@/lib/text-entry";
import { says } from "./complete";
import type { CypherTitle, CypherVocabulary } from "./contract";
import { unquote } from "./language";
import { sameKind } from "./place";
import { roomOf } from "./room";
import {
  type Comparison,
  type Condition,
  comparisonsFor,
  type Field,
  fieldsOf,
  find,
  fitted,
  isQueryOf,
  kindsInWords,
  kindsOf,
  leadsTo,
  MOST_CONDITIONS,
  MOST_STEPS,
  nameKey,
  needsValue,
  ORDERS,
  type Order,
  ordersFor,
  type Sentence,
  SHOWS,
  type Show,
  showing,
  stepsFrom,
  toQuery,
  verb,
  whose,
} from "./sentence";

/** A choice in the sentence: a native list under words of the sentence's own. */
function Choice({
  label,
  value,
  options,
  words,
  onChange,
}: {
  label: string;
  value: string;
  options: readonly (readonly [value: string, words: string])[];
  /** What the sentence says, when the list says more. */
  words?: string;
  onChange(value: string): void;
}) {
  const said = words ?? options.find(([option]) => option === value)?.[1] ?? value;
  return (
    <span className="cypher-pick">
      <span aria-hidden>{said}</span>
      <ChevronDown aria-hidden />
      <select aria-label={label} value={value} onChange={(event) => onChange(event.target.value)}>
        {options.map(([option, text]) => (
          <option key={option} value={option}>
            {text}
          </option>
        ))}
      </select>
    </span>
  );
}

interface Suggestion {
  text: string;
  words: string;
}

/** The value of a condition: typed, with what the drives have under it. */
function Value({
  label,
  value,
  floats,
  suggest,
  onChange,
  onRun,
}: {
  label: string;
  value: string;
  floats: HTMLElement | null;
  suggest(text: string): Promise<Suggestion[]>;
  onChange(value: string): void;
  onRun(): void;
}) {
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const asked = useRef(0);
  const [offers, setOffers] = useState<Suggestion[]>([]);
  const [at, setAt] = useState(-1);
  const [spot, setSpot] = useState({ left: 0, top: 0 });
  const open = offers.length > 0;
  const ask = (text: string) => {
    asked.current += 1;
    const mine = asked.current;
    suggest(text).then((found) => {
      if (mine !== asked.current) return;
      setOffers(found.slice(0, 10));
      setAt(-1);
    }, logFailure("cypher.suggest"));
  };
  const close = () => {
    asked.current += 1;
    setOffers([]);
  };
  const take = (text: string) => {
    onChange(text);
    close();
    field.current?.focus();
  };
  // Under the field and inside the panel, whose box clips what leaves it. The query over it may
  // have grown a line with this very letter, so it is measured each time.
  useLayoutEffect(() => {
    if (!open || floats === null) return;
    const input = field.current?.getBoundingClientRect();
    if (input === undefined) return;
    const from = floats.getBoundingClientRect();
    const { left: start, right: end } = roomOf(floats);
    const width = list.current?.offsetWidth ?? 0;
    const left = Math.max(start, Math.min(input.left, end - width)) - from.left;
    const top = input.bottom - from.top + 6;
    if (left !== spot.left || top !== spot.top) setSpot({ left, top });
  });
  useLayoutEffect(() => {
    if (at >= 0) list.current?.children[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);
  return (
    <>
      <input
        ref={field}
        className="cypher-value"
        type="text"
        role="combobox"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-autocomplete="list"
        aria-activedescendant={at >= 0 ? `${id}-${at}` : undefined}
        autoComplete="off"
        {...NO_TEXT_SUBSTITUTION}
        placeholder="…"
        style={{ width: `${Math.min(24, Math.max(5, value.length + 2))}ch` }}
        value={value}
        onChange={(event) => {
          onChange(event.target.value);
          ask(event.target.value);
        }}
        onFocus={() => value === "" && ask("")}
        onClick={() => !open && ask(value)}
        onBlur={close}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          const down = event.key === "ArrowDown";
          if (down || event.key === "ArrowUp") {
            event.preventDefault();
            if (!open) ask(value);
            else setAt((at + (down ? 1 : offers.length)) % offers.length);
          } else if (event.key === "Enter") {
            event.preventDefault();
            if (open && at >= 0) take(offers[at].text);
            else {
              close();
              onRun();
            }
          } else if (event.key === "Escape" && open) {
            event.preventDefault();
            event.stopPropagation();
            close();
          }
        }}
      />
      {open &&
        floats !== null &&
        createPortal(
          <div
            ref={list}
            id={id}
            className="cypher-list"
            role="listbox"
            aria-label={label}
            style={spot}
          >
            {offers.map((offer, index) => (
              // biome-ignore lint/a11y/useKeyWithClickEvents: the field's own keys choose
              // biome-ignore lint/a11y/useFocusableInteractive: the field keeps the focus
              <div
                key={`${offer.text} ${offer.words}`}
                id={`${id}-${index}`}
                role="option"
                aria-selected={index === at}
                // The field keeps the focus, so its blur does not close the list first.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => take(offer.text)}
              >
                <span>{offer.text}</span> <small>{offer.words}</small>
              </div>
            ))}
          </div>,
          floats,
        )}
    </>
  );
}

const Remove = ({ label, onClick }: { label: string; onClick(): void }) => (
  <button
    type="button"
    className="cypher-remove"
    aria-label={label}
    title={label}
    onClick={onClick}
  >
    <X aria-hidden />
  </button>
);

export interface BuilderProps {
  query: string;
  /** What `query` is as a sentence; `null` when the builder cannot say it. */
  sentence: Sentence | null;
  /** A question from the templates that is not one of the builder's sentences. */
  fromTemplate: boolean;
  vocabulary: CypherVocabulary;
  /** Where its lists float: inside the panel. */
  floats: HTMLElement | null;
  titles(text: string, collection?: boolean): Promise<CypherTitle[]>;
  onQuery(query: string): void;
  onRun(): void;
}

const ANYTHING = "";

export function Builder({
  query,
  sentence,
  fromTemplate,
  vocabulary,
  floats,
  titles,
  onQuery,
  onRun,
}: BuilderProps) {
  // The sentence as chosen, which may say more than the query: a condition with no value yet.
  const [draft, setDraft] = useState<Sentence | null>(null);
  const root = useRef<HTMLFieldSetElement>(null);
  /** What takes the focus once the sentence is drawn again: the button pressed may be gone. */
  const next = useRef<string | null>(null);
  const now = draft !== null && isQueryOf(draft, query, vocabulary) ? draft : sentence;
  const empty = query.trim() === "";

  /** The builder had the focus: what had it may be drawn no more. */
  const held = useRef(false);
  useLayoutEffect(() => {
    const all = next.current && root.current?.querySelectorAll<HTMLElement>(next.current);
    next.current = null;
    if (all && all.length > 0) all[all.length - 1].focus();
    else if (held.current && document.activeElement === document.body) {
      root.current?.querySelector("select")?.focus();
    }
  });
  const holds = {
    onFocus: () => {
      held.current = true;
    },
    // Not when it goes with what had it: that leaves no trace here.
    onBlur: () => {
      held.current = false;
    },
  };

  const change = (chosen: Sentence, focus?: string) => {
    next.current = focus ?? null;
    const right = fitted(chosen, vocabulary);
    setDraft(right);
    onQuery(toQuery(right, vocabulary));
  };

  if (now === null && !empty) {
    return (
      <fieldset ref={root} className="cypher-build" aria-label="Builder" {...holds}>
        <span className="cypher-by">{fromTemplate ? "From a template" : "Written by hand"}</span>
        <button
          type="button"
          className="cypher-add"
          onClick={() => {
            next.current = "select";
            setDraft(null);
            onQuery("");
          }}
        >
          Start again here
        </button>
      </fieldset>
    );
  }

  const kindOptions = (names: readonly string[], anything = "things"): [string, string][] => [
    ...names.map((name): [string, string] => [name, kindsInWords(vocabulary, name)]),
    [ANYTHING, anything],
  ];
  const all = vocabulary.kinds.map(({ name }) => name);
  const asKind = (value: string) => (value === ANYTHING ? null : value);

  if (now === null || empty) {
    return (
      <fieldset ref={root} className="cypher-build" aria-label="Builder" {...holds}>
        <span>Find</span>
        <Choice
          label="What to find"
          value="?"
          words="what?"
          options={[["?", "what?"], ...kindOptions(all, "anything")]}
          onChange={(value) => value !== "?" && change(find(asKind(value)))}
        />
      </fieldset>
    );
  }

  const kinds = kindsOf(now);
  const last = kinds[kinds.length - 1];
  const set = (part: Partial<Sentence>, focus?: string) => change({ ...now, ...part }, focus);
  const setStep = (at: number, step: Partial<Sentence["steps"][number]>) =>
    set({ steps: now.steps.map((old, i) => (i === at ? { ...old, ...step } : old)) });
  const setCondition = (at: number, condition: Partial<Condition>) =>
    set({ where: now.where.map((old, i) => (i === at ? { ...old, ...condition } : old)) });
  const canStep = now.steps.length < MOST_STEPS && stepsFrom(vocabulary, last).length > 0;

  const suggestionsFor = (of: number, field: Field) => async (text: string) => {
    if (field.key === "name") {
      const kind = kinds[of];
      const folders = kind === null ? undefined : sameKind(kind, "Collection");
      return (await titles(text, folders)).map(({ title, where }) => ({
        text: title,
        words: where,
      }));
    }
    const property = vocabulary.properties.find(({ key }) => key === field.key);
    const values =
      field.key === "tags" || field.key === "text"
        ? vocabulary.tags.map((tag) => ({ text: tag.text, words: tag.count.toLocaleString("en") }))
        : (property?.samples ?? []).map((sample) => ({ text: unquote(sample), words: "" }));
    return values.filter((value) => value.text !== text && says(text, value.text) > 0);
  };

  /** The fields of everything the sentence names, each with whose it is. */
  const fields = kinds.flatMap((kind, of) =>
    fieldsOf(vocabulary, kind).map((field) => ({
      id: `${of}.${field.key}`,
      of,
      field,
      words: `${whose(now, of, vocabulary)}${field.label}`,
    })),
  );
  const condition = (one: Condition, at: number): ReactNode => {
    const chosen =
      fields.find(({ of, field }) => of === one.of && one.key === field.key) ?? fields[0];
    const comparisons = comparisonsFor(chosen.field.value);
    return (
      <span key={at} className="cypher-phrase">
        <span>{at === 0 ? "where" : "and"}</span>
        <Choice
          label="Whose, and what of it"
          value={chosen.id}
          options={fields.map(({ id, words }) => [id, words])}
          onChange={(id) => {
            const asked = fields.find((field) => field.id === id);
            if (asked === undefined) return;
            const fits = comparisonsFor(asked.field.value);
            const is = fits.some(([can]) => can === one.is) ? one.is : fits[0][0];
            setCondition(at, { of: asked.of, key: asked.field.key, is, value: "" });
          }}
        />
        <Choice
          label="How it compares"
          value={one.is}
          options={comparisons}
          onChange={(is) => setCondition(at, { is: is as Comparison })}
        />
        {needsValue(one.is) &&
          (chosen.field.value === "boolean" ? (
            <Choice
              label="Value"
              value={one.value}
              words={{ true: "yes", false: "no" }[one.value] ?? "…"}
              options={[
                ["", "…"],
                ["true", "yes"],
                ["false", "no"],
              ]}
              onChange={(value) => setCondition(at, { value })}
            />
          ) : (
            <Value
              label={`Value of ${chosen.words}`}
              value={one.value}
              floats={floats}
              suggest={suggestionsFor(one.of, chosen.field)}
              onChange={(value) => setCondition(at, { value })}
              onRun={onRun}
            />
          ))}
        <Remove
          label="Remove this condition"
          onClick={() => set({ where: now.where.filter((_, i) => i !== at) }, ".cypher-add")}
        />
      </span>
    );
  };

  return (
    <fieldset ref={root} className="cypher-build" aria-label="Builder" {...holds}>
      <span className="cypher-phrase">
        <span>Find</span>
        <Choice
          label="What to find"
          value={now.find ?? ANYTHING}
          options={kindOptions(all, "anything")}
          words={kindsInWords(vocabulary, now.find)}
          onChange={(value) => set({ find: asKind(value) })}
        />
      </span>
      {now.steps.map((step, at) => {
        const can = stepsFrom(vocabulary, kinds[at]);
        const reach = leadsTo(vocabulary, kinds[at], step);
        const same = can.findIndex((one) => step.relation === one.relation && one.way === step.way);
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: a step is its place in the sentence
          <span key={at} className="cypher-phrase" data-step={at}>
            <span>that</span>
            <Choice
              label="How they are joined"
              value={String(same)}
              options={can.map((one, i) => [String(i), verb(vocabulary, one)])}
              onChange={(value) => {
                const joins = can[Number(value)];
                const [first] = leadsTo(vocabulary, kinds[at], joins);
                setStep(at, { ...joins, kind: first ?? null });
              }}
            />
            <Choice
              label="To what"
              value={step.kind ?? ANYTHING}
              options={kindOptions(reach)}
              onChange={(value) => setStep(at, { kind: asKind(value) })}
            />
            <Remove
              label="Remove this step"
              onClick={() => set({ steps: now.steps.slice(0, at) }, ".cypher-add")}
            />
          </span>
        );
      })}
      {canStep && (
        <button
          type="button"
          className="cypher-add"
          onClick={() => {
            const [first] = stepsFrom(vocabulary, last);
            const [kind] = leadsTo(vocabulary, last, first);
            const steps = [...now.steps, { ...first, kind: kind ?? null }];
            set({ steps }, `[data-step="${now.steps.length}"] select`);
          }}
        >
          + that
        </button>
      )}
      {now.where.map(condition)}
      {now.where.length < MOST_CONDITIONS && (
        <button
          type="button"
          className="cypher-add"
          onClick={() => {
            const name: Condition = { of: 0, key: nameKey(now.find), is: "has", value: "" };
            set({ where: [...now.where, name] }, ".cypher-value");
          }}
        >
          {now.where.length === 0 ? "+ where" : "+ and"}
        </button>
      )}
      <span className="cypher-phrase">
        <span>show</span>
        <Choice
          label="What to show"
          value={now.show}
          options={(Object.keys(SHOWS) as Show[])
            .filter((show) => show !== "each" || now.steps.length > 0)
            .map((show) => [show, SHOWS[show]])}
          onChange={(show) => set(showing(show as Show))}
        />
        {now.show !== "many" && (
          <>
            <Choice
              label="In what order"
              value={now.order}
              options={ordersFor(now, vocabulary).map((order) => [order, ORDERS[order]])}
              onChange={(order) => set({ order: order as Order })}
            />
            <Choice
              label="How many at most"
              value={String(now.most ?? "")}
              words={now.most === null ? "all" : `at most ${now.most}`}
              options={[
                ["", "all"],
                ...[...new Set([10, 25, 50, 100, now.most ?? 10])]
                  .sort((a, b) => a - b)
                  .map((most): [string, string] => [String(most), `at most ${most}`]),
              ]}
              onChange={(most) => set({ most: most === "" ? null : Number(most) })}
            />
          </>
        )}
      </span>
    </fieldset>
  );
}
