/**
 * The chips of the unfolded search bar: where it searches and what it leaves out (E05-REQ-02). The
 * unfolding loads them (`FACE_FILTER` in `pressed.ts`), so the map's first load does not carry them.
 */
import { useRef } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { domainOf, driveKey, type TagOption } from "./atlas";
import { AddChip, Chip, TagChip } from "./chips";
import { DriveMark } from "./drive-marks";
import { type Added, BANDS, withNamedProperty } from "./find-rules";
import { KINDS } from "./find-words";
import { PRIORITY_LABEL } from "./layout";
import type { SearchQuestion } from "./search-question";
import { TagInput } from "./tag-input";
import { useTagChips } from "./use-tag-chips";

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
  active = true,
}: {
  question: SearchQuestion;
  drives: readonly DomainVm[];
  current: { id: string; title: string } | null;
  onNotice(notice: string | null): void;
  onChange(part: Partial<SearchQuestion>): void;
  propertiesCalled(written: string): Promise<string[]>;
  loadTags?: () => Promise<readonly TagOption[]>;
  active?: boolean;
}) {
  const { under, kind, priorities, tags, properties } = question;
  const excludedTags = question.excludedTags ?? [];
  const latest = useRef(properties);
  latest.current = properties;
  const cypher = question.how === "cypher";
  const change = (part: Partial<SearchQuestion>) => {
    onNotice(null);
    onChange(part);
  };
  const {
    box,
    add,
    toggle: switchTag,
    remove,
  } = useTagChips({ tags, excludedTags }, change, onNotice);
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
      ref={box}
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
              onToggle={() => switchTag(tag, false)}
              onRemove={() => remove(tag, false)}
            />
          ))}
          {excludedTags.map((tag) => (
            <TagChip
              key={`-#${tag}`}
              tag={tag}
              excluded
              onToggle={() => switchTag(tag, true)}
              onRemove={() => remove(tag, true)}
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
            active={active}
            onAdd={add}
          />
          <AddChip
            label="Only with a property"
            placeholder="+ key=value"
            active={active}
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
