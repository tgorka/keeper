/**
 * When a node was made and last changed, and whose it was (map-ways E01-REQ-14, D-110): `Created`
 * and `Modified` among the Inspector's facts and among all its properties. Each says the day and
 * how long ago that was. All properties adds the hour and any known writer. What is not known on
 * this device reads `Not known here`.
 */
import { useEffect, useState } from "react";
import type { GraphNodeTimesVm, GraphWriter } from "@/lib/core/gen/operations";
import { longDate, shortDate } from "./layout";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

const WRITERS: Record<GraphWriter, string> = {
  me: "you",
  person: "another person",
  agent: "an agent",
  tool: "a program",
};

/** The moment `ms`, where it is one of a year with four digits. */
function momentOf(ms: number | null | undefined): Date | null {
  if (ms == null) return null;
  const at = new Date(ms);
  return at.getFullYear() >= 0 && at.getFullYear() <= 9999 ? at : null;
}

const two = (n: number, digits = 2) => String(n).padStart(digits, "0");
const midnight = (at: Date) => new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime();
const ago = (n: number, unit: string) => `${n} ${unit}${n === 1 ? "" : "s"} ago`;

/**
 * How long before `nowMs` the moment `at` was, in words. Half a day back is still hours, so the
 * evening is not `yesterday` at one at night. What a clock that runs ahead wrote is `just now`.
 */
export function ageInWords(at: Date, nowMs: number): string {
  const past = nowMs - at.getTime();
  if (past < MINUTE) return "just now";
  if (past < HOUR) return ago(Math.floor(past / MINUTE), "minute");
  const now = new Date(nowMs);
  // Rounded: a day of 23 or 25 hours is one day.
  const days = Math.round((midnight(now) - midnight(at)) / DAY);
  if (days === 0 || past < 12 * HOUR) return ago(Math.floor(past / HOUR), "hour");
  if (days === 1) return "yesterday";
  if (days < 7) return ago(days, "day");
  const months =
    (now.getFullYear() - at.getFullYear()) * 12 +
    (now.getMonth() - at.getMonth()) -
    (now.getDate() < at.getDate() ? 1 : 0);
  if (months < 1) return ago(Math.floor(days / 7), "week");
  return months < 12 ? ago(months, "month") : ago(Math.floor(months / 12), "year");
}

/** Now, read twice a minute. `place-row.tsx` has one too, but it would bring the places' rows along. */
function useNow(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), MINUTE / 2);
    return () => clearInterval(timer);
  }, []);
  return now;
}

const localDay = (at: Date) =>
  `${two(at.getFullYear(), 4)}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;

function Moment({
  ms,
  by,
  now,
  full,
}: {
  ms?: number;
  by?: GraphWriter;
  now: number;
  full?: boolean;
}) {
  const at = momentOf(ms);
  if (at === null) return <span className="journey-water-quiet">Not known here</span>;
  const day = localDay(at);
  // A newer keeper may name a writer this one has no word for.
  const writer = by === undefined ? undefined : WRITERS[by];
  return (
    <>
      {/* The time goes under the day before either is cut off. */}
      <time className="journey-water-fact-val flex-wrap tabular-nums" dateTime={at.toISOString()}>
        <span className="whitespace-nowrap">
          {longDate(day)}
          {full && ","}
        </span>
        {full && (
          <>
            {" "}
            <span className="whitespace-nowrap">{`${two(at.getHours())}:${two(at.getMinutes())}`}</span>
          </>
        )}
      </time>
      <span className="journey-water-quiet">
        {ageInWords(at, now)}
        {writer !== undefined && ` · by ${writer}`}
      </span>
    </>
  );
}

interface NodeTimesProps {
  /** Absent where an older keeper, or an edit that waits alone, says nothing. */
  times: GraphNodeTimesVm | null | undefined;
  properties?: boolean;
  /** Only the preview has room for just one day. Older drives can still supply a document date. */
  preview?: { date: string | null };
}

export function NodeTimes({ preview, ...facts }: NodeTimesProps) {
  if (!preview) return <TimeFacts {...facts} />;
  const changed = momentOf(facts.times?.changed_ms);
  const at = changed ?? momentOf(facts.times?.created_ms);
  const date = at ? localDay(at) : preview.date;
  if (!date) return null;
  const label = at ? (changed ? "Modified " : "Created ") : "";
  return (
    <time dateTime={at?.toISOString() ?? date} title={label + longDate(date)}>
      · {label}
      {shortDate(date)}
    </time>
  );
}

/** `Created` and `Modified`: two facts of the folded Inspector, or two of its `properties`. */
function TimeFacts({ times, properties }: NodeTimesProps) {
  const now = useNow();
  const rows = [
    { label: "Created", ms: times?.created_ms, by: times?.created_by },
    { label: "Modified", ms: times?.changed_ms, by: times?.changed_by },
  ];
  return rows.map(({ label, ms, by }) =>
    properties ? (
      <div key={label} className="journey-water-prop" data-field={label.toLowerCase()}>
        <dt>{label}</dt>
        <dd>
          <Moment full ms={ms} by={by} now={now} />
        </dd>
      </div>
    ) : (
      <div key={label} className="journey-water-fact" data-fact={label.toLowerCase()}>
        <span className="journey-water-label">{label}</span>
        <Moment ms={ms} now={now} />
      </div>
    ),
  );
}
