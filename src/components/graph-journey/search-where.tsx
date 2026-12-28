/**
 * The chips of the unfolded search bar: where it searches and what it leaves out (E05-REQ-02). The
 * unfolding loads them (`FACE_FILTER` in `pressed.ts`), so the map's first load does not carry them.
 */
import { useLayoutEffect, useRef } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { domainOf, driveKey, type TagOption } from "./atlas";
import { AddChip, Chip, TagChip } from "./chips";
import { DriveMark } from "./drive-marks";
import {
  type Added,
  addTagFilter,
  BANDS,
  KINDS,
  removeTagFilter,
  toggleTagFilter,
  withNamedProperty,
} from "./find-rules";
import { PRIORITY_LABEL } from "./layout";
import type { SearchQuestion } from "./search-question";
import { TagInput } from "./tag-input";

/** The drives to choose from: those on the map, and those `question` names though they are not. */
function drivesOffered(
  { drives: named }: SearchQuestion,
  drives: readonly DomainVm[],
): readonly DomainVm[] {
  const on = new Set(drives.map(driveKey));
  const off = (named ?? []).filter((key) => !on.has(key));
  return [
    ...drives,
    ...off.map((key) => {
      const domain = domainOf(key);
      return { domain, server: key.slice(0, -domain.length - 1) };
    }),
  ];
}

/**
 * Where to search: every drive, unless the person narrows it here (E05-REQ-02). A query says for
 * itself what it looks for, so it has only the chips that say where.
 */
export function SearchWhere({
  question,
  drives,
  current,
  onNotice,
  onChange,
  propertiesCalled,
  loadTags,
}: {
  question: SearchQuestion;
  drives: readonly DomainVm[];
  current: { id: string; title: string } | null;
  onNotice(notice: string | null): void;
  onChange(part: Partial<SearchQuestion>): void;
  propertiesCalled(written: string): Promise<string[]>;
  loadTags?: () => Promise<readonly TagOption[]>;
}) {
  const { under, kind, priorities, tags, properties } = question;
  const excludedTags = question.excludedTags ?? [];
  const latest = useRef(properties);
  latest.current = properties;
  const latestTags = useRef({ tags, excludedTags });
  latestTags.current = { tags, excludedTags };
  const whereRef = useRef<HTMLDivElement>(null);
  const refocusTag = useRef<string | null>(null);
  useLayoutEffect(() => {
    const tag = refocusTag.current;
    if (tag === null) return;
    refocusTag.current = null;
    const buttons = whereRef.current?.querySelectorAll<HTMLButtonElement>("[data-tag-toggle]");
    if (buttons === undefined) return;
    for (const button of buttons) {
      if (button.dataset.tagToggle === tag) {
        button.focus({ preventScroll: true });
        break;
      }
    }
  });
  const cypher = question.how === "cypher";
  const change = (part: Partial<SearchQuestion>) => {
    onNotice(null);
    onChange(part);
  };
  const addTag = (raw: string, exclude?: boolean) => {
    const cur = latestTags.current;
    const next = addTagFilter(cur, raw, exclude);
    if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
      latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
      change({ tags: next.tags, excludedTags: next.excludedTags });
    }
    onNotice(next.notice);
    return next.notice === null;
  };
  const offered = drivesOffered(question, drives);
  const asked = question.drives ?? drives.map(driveKey);
  const toggle = (key: string) => {
    const next = offered
      .map(driveKey)
      .filter((one) => (one === key ? !asked.includes(key) : asked.includes(one)));
    const all =
      next.length === drives.length && drives.every((one) => next.includes(driveKey(one)));
    change({ drives: all ? null : next });
  };
  /** Nothing but the drives stands here. */
  const alone = cypher && under === null && current === null;
  if (alone && offered.length < 2) return null;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
    <div
      ref={whereRef}
      role="group"
      aria-label="Where to search"
      className="journey-search-where"
      data-drives={alone ? "" : undefined}
    >
      {offered.length > 1 && (
        <>
          {offered.map((drive) => {
            const on = asked.includes(driveKey(drive));
            const last = on && asked.length === 1;
            return (
              <Chip
                key={driveKey(drive)}
                pressed={on}
                // Something is searched, whatever is pressed.
                disabled={last}
                title={
                  last ? undefined : on ? `Leave ${drive.domain} out` : `Search ${drive.domain} too`
                }
                onClick={() => toggle(driveKey(drive))}
              >
                <DriveMark drive={drive} />
                {drive.domain}
              </Chip>
            );
          })}
          {!alone && <span className="journey-search-rule" aria-hidden />}
        </>
      )}
      {under !== null && under.id !== current?.id && (
        <Chip pressed onClick={() => change({ under: null })}>
          Only under {under.title}
        </Chip>
      )}
      {current !== null && (
        <Chip
          pressed={under?.id === current.id}
          onClick={() => change({ under: under?.id === current.id ? null : current })}
        >
          Only under {current.title}
        </Chip>
      )}
      {!cypher && (
        <>
          {KINDS.map(({ id, label }) => (
            <Chip
              key={id}
              pressed={kind === id}
              onClick={() => change({ kind: kind === id ? null : id })}
            >
              {label}
            </Chip>
          ))}
          {BANDS.map((band) => (
            <Chip
              key={band}
              pressed={priorities.includes(band)}
              onClick={() =>
                change({
                  priorities: priorities.includes(band)
                    ? priorities.filter((one) => one !== band)
                    : [...priorities, band],
                })
              }
            >
              {PRIORITY_LABEL[band]}
            </Chip>
          ))}
          {tags.map((tag) => (
            <TagChip
              key={`#${tag}`}
              tag={tag}
              excluded={false}
              onToggle={() => {
                const active = document.activeElement;
                const hadFocus = active instanceof HTMLElement && active.dataset.tagToggle === tag;
                const cur = latestTags.current;
                const next = toggleTagFilter(cur, tag, false);
                if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
                  if (hadFocus) refocusTag.current = tag;
                  latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
                  change({ tags: next.tags, excludedTags: next.excludedTags });
                }
                onNotice(next.notice);
              }}
              onRemove={() => {
                const next = removeTagFilter(latestTags.current, tag, false);
                latestTags.current = next;
                change(next);
              }}
            />
          ))}
          {excludedTags.map((tag) => (
            <TagChip
              key={`-#${tag}`}
              tag={tag}
              excluded
              onToggle={() => {
                const active = document.activeElement;
                const hadFocus = active instanceof HTMLElement && active.dataset.tagToggle === tag;
                const cur = latestTags.current;
                const next = toggleTagFilter(cur, tag, true);
                if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
                  if (hadFocus) refocusTag.current = tag;
                  latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
                  change({ tags: next.tags, excludedTags: next.excludedTags });
                }
                onNotice(next.notice);
              }}
              onRemove={() => {
                const next = removeTagFilter(latestTags.current, tag, true);
                latestTags.current = next;
                change(next);
              }}
            />
          ))}
          {properties.map((pair) => (
            <Chip
              key={pair}
              pressed
              onClick={() => change({ properties: properties.filter((one) => one !== pair) })}
            >
              {pair}
              <span className="sr-only"> (remove)</span>
            </Chip>
          ))}
          <TagInput
            label="Only with a tag"
            placeholder="+ #tag"
            selectedTags={tags}
            excludedTags={excludedTags}
            loadTags={loadTags}
            surface="search"
            onAdd={addTag}
          />
          <AddChip
            label="Only with a property"
            placeholder="+ key=value"
            onAdd={(raw) => {
              const take = ({ list, notice }: Added) => {
                if (list !== latest.current) change({ properties: list });
                onNotice(notice);
                return notice === null;
              };
              const added = withNamedProperty(() => latest.current, raw, propertiesCalled);
              return added instanceof Promise ? added.then(take) : take(added);
            }}
          />
        </>
      )}
    </div>
  );
}
