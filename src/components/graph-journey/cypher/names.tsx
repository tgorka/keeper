/** What a person can pick from under the field: the questions, and the names in their drives. */
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { joinsInWords, kindLabel, plural } from "./complete";
import type { CypherVocabulary } from "./contract";
import { plainName } from "./language";
import { sentenceParts, type Template } from "./templates";
import { useRoving } from "./use-roving";
import type { Named } from "./write-name";

export function Questions({
  templates,
  onPick,
}: {
  templates: readonly Template[];
  onPick(template: Template): void;
}) {
  const roving = useRoving();
  return (
    <section className="cypher-col" aria-labelledby="cypher-questions">
      <h3 id="cypher-questions" className="cypher-h">
        Templates
      </h3>
      <ul className="cypher-scroll" {...roving.list}>
        {templates.map((template, at) => (
          <li key={template.id}>
            <button
              type="button"
              className="cypher-row"
              onClick={() => onPick(template)}
              {...roving.item(at, templates.length)}
            >
              <span className="cypher-says">
                {sentenceParts(template).map(({ text, blank }) =>
                  blank ? <em key={text}>{text}</em> : text,
                )}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

interface Row extends Named {
  /** As a query writes it: `:Collection`, `.status`, `#work`. */
  text: string;
  words: string;
  count: number;
}

const FIRST = 5;
const MARKS: Record<Named["is"], string> = { kind: ":", relation: ":", property: ".", tag: "#" };

function rowsOf(vocabulary: CypherVocabulary): { group: string; rows: Row[] }[] {
  const row = (is: Named["is"], name: string, words: string, count: number): Row => ({
    is,
    name,
    text: MARKS[is] + plainName(name),
    words,
    count,
  });
  const { kinds, relations, properties, tags } = vocabulary;
  return [
    { group: "Kinds", rows: kinds.map((k) => row("kind", k.name, k.label, k.count)) },
    {
      group: "Relations",
      rows: relations.map((r) =>
        row("relation", r.name, joinsInWords(vocabulary, r.name, 1) || r.label, r.count),
      ),
    },
    {
      group: "Properties",
      rows: properties.map((p) => {
        const kinds = p.kinds.map((kind) => plural(kindLabel(vocabulary, kind)));
        const on =
          kinds.length > 0 ? kinds : p.relations.map((relation) => `:${plainName(relation)}`);
        return row("property", p.key, `${p.value} on ${on.slice(0, 2).join(", ")}`, p.count);
      }),
    },
    { group: "Tags", rows: tags.map((tag) => row("tag", tag.text, "tag", tag.count)) },
  ].filter(({ rows }) => rows.length > 0);
}

export function DriveNames({
  vocabulary,
  onPick,
}: {
  vocabulary: CypherVocabulary;
  onPick(named: Named): void;
}) {
  const roving = useRoving();
  const [whole, setWhole] = useState<ReadonlySet<string>>(new Set());
  const groups = useMemo(() => rowsOf(vocabulary), [vocabulary]);
  const list = useRef<HTMLDivElement>(null);
  /** The group just opened: its first new name takes the focus of the button that is gone. */
  const opened = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (opened.current === null) return;
    const rows = list.current?.querySelectorAll(`[aria-label="${opened.current}"] button`);
    opened.current = null;
    (rows?.[FIRST] as HTMLButtonElement | undefined)?.focus();
  });
  const shown = groups.map(({ group, rows }) => {
    // One name more takes no more room than the button that would show it.
    const all = whole.has(group) || rows.length <= FIRST + 1;
    return { group, rows: all ? rows : rows.slice(0, FIRST), more: all ? 0 : rows.length - FIRST };
  });
  const count = shown.reduce((sum, { rows, more }) => sum + rows.length + (more > 0 ? 1 : 0), 0);
  let at = 0;
  return (
    <section className="cypher-col" aria-labelledby="cypher-names">
      <h3 id="cypher-names" className="cypher-h">
        In these drives
      </h3>
      <div ref={list} className="cypher-scroll" {...roving.list}>
        {shown.map(({ group, rows, more }) => (
          <ul key={group} aria-label={group}>
            {rows.map((row) => (
              <li key={row.name}>
                <button
                  type="button"
                  className="cypher-row"
                  onClick={() => onPick(row)}
                  {...roving.item(at++, count)}
                >
                  {/* The spaces are for who hears it: drawn, the row has gaps. */}
                  <code className={`cypher-name-${row.is}`}>{row.text}</code>{" "}
                  <span className="cypher-words">{row.words}</span>{" "}
                  <span className="cypher-count">{row.count.toLocaleString("en")}</span>
                </button>
              </li>
            ))}
            {more > 0 && (
              <li>
                <button
                  type="button"
                  className="cypher-row cypher-more"
                  onClick={() => {
                    opened.current = group;
                    setWhole((prev) => new Set(prev).add(group));
                  }}
                  {...roving.item(at++, count)}
                >
                  {`${more} more ${group.toLowerCase()}`}
                </button>
              </li>
            )}
          </ul>
        ))}
      </div>
    </section>
  );
}
