/**
 * The calendar's answer for `bun run dev` (D-62): two drives with an agenda each, this week's, a
 * viewing aid. Which day an event is on, what is left out and where one can go from a week are
 * Rust's (`keeper-calendar`); where the two disagree, this file is wrong.
 *
 * `?calendar=late` has the company's calendar late since Monday; `?calendar=unread` has one file that
 * is damaged and one that is not on this device; `?calendar=failed` cannot read the second drive.
 */
import type {
  CalendarDaysInput,
  CalendarDaysVm,
  CalendarEventVm,
  CalendarRangeVm,
  CalendarSpan,
} from "@/lib/core/gen/operations";
import { RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";

const DAY = 24 * 60 * 60_000;
const param = () => new URLSearchParams(window.location.search).get("calendar");

/** Dates are counted in UTC here, so no change of the clocks moves one. */
const dateOf = (ms: number) => new Date(ms).toISOString().slice(0, 10);
const msOf = (date: string) => Date.parse(`${date}T00:00:00Z`);
function todayMs(): number {
  const now = new Date();
  return Date.UTC(now.getFullYear(), now.getMonth(), now.getDate());
}
const words = (ms: number, options: Intl.DateTimeFormatOptions) =>
  new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", ...options }).format(ms).replace(",", "");

function spanAround(span: CalendarSpan, ms: number): [number, number] {
  if (span === "day") return [ms, ms];
  const at = new Date(ms);
  if (span === "week") {
    const monday = ms - ((at.getUTCDay() + 6) % 7) * DAY;
    return [monday, monday + 6 * DAY];
  }
  const [year, month] = [at.getUTCFullYear(), at.getUTCMonth()];
  return [Date.UTC(year, month, 1), Date.UTC(year, month + 1, 0)];
}
const SPANS: readonly CalendarSpan[] = ["day", "week", "month"];
const spanOf = ([from, to]: [number, number]): CalendarSpan | null =>
  SPANS.find((span) => spanAround(span, from).join() === [from, to].join()) ?? null;
const vm = ([from, to]: [number, number]): CalendarRangeVm => ({
  from: dateOf(from),
  to: dateOf(to),
});

interface MockEvent extends Partial<CalendarEventVm> {
  id: string;
  title: string;
  /** Days after this week's Monday, the first and the last. */
  on: [number, number];
  /** `10:00–10:45`; without it the whole day. */
  time?: string;
}

const CALENDARS: Record<
  string,
  { folder: string; id: string; title: string; events: MockEvent[] }
> = {
  [RIVER_DOMAIN.domain]: {
    folder: "home",
    id: "primary",
    title: "Home",
    events: [
      { id: "swim", title: "Swimming", on: [0, 0], time: "18:00–19:00", place: "City pool" },
      { id: "trip", title: "Trip to the lake", on: [4, 6] },
      { id: "dinner", title: "Dinner with Ada", on: [2, 2], time: "19:30–21:00", place: null },
    ],
  },
  [TEAM_DOMAIN.domain]: {
    folder: "work",
    id: "primary",
    title: "Work",
    events: [
      {
        id: "plan",
        title: "Planning",
        on: [2, 2],
        time: "10:00–10:45",
        place: "Room 2",
        response: "needs_action",
      },
      {
        id: "review",
        title: "Design review with the whole team and two guests",
        on: [3, 3],
        time: "14:00–15:30",
        place: "Room with the long table, second floor",
        status: "tentative",
      },
    ],
  },
};

function eventsOn(domain: string, ms: number): CalendarEventVm[] {
  const { folder, id: calendar, events } = CALENDARS[domain];
  const [monday] = spanAround("week", todayMs());
  return events
    .filter(({ on: [first, last] }) => ms >= monday + first * DAY && ms <= monday + last * DAY)
    .map(({ on: _, time, ...event }) => {
      const [hour, minute] = (time ?? "00:00").split(/[:–]/).map(Number);
      return {
        folder,
        calendar,
        when: time ?? "All day",
        all_day: time === undefined,
        at_ms: ms + (hour * 60 + minute) * 60_000,
        place: null,
        status: "confirmed" as const,
        response: "accepted" as const,
        url: `https://calendar.example/event?eid=${event.id}`,
        ...event,
      };
    })
    .sort((a, b) => Number(b.all_day) - Number(a.all_day) || a.at_ms - b.at_ms);
}

function titleOf([from, to]: [number, number]): string {
  const whole = { day: "numeric", month: "long", year: "numeric" } as const;
  if (from === to) return words(from, { weekday: "long", ...whole });
  if (spanOf([from, to]) === "month") return words(from, { month: "long", year: "numeric" });
  const one = words(from, { month: "long" }) === words(to, { month: "long" });
  return `${words(from, one ? { day: "numeric" } : { day: "numeric", month: "long" })} to ${words(to, whole)}`;
}

/** `calendar.days` of one drive; `undefined` for one that has no calendar here. */
export function calendarDays({
  target,
  from,
  to,
  span,
}: CalendarDaysInput): CalendarDaysVm | undefined {
  const today = todayMs();
  const has = target.domain in CALENDARS;
  if (param() === "failed" && target.domain === TEAM_DOMAIN.domain) return undefined;
  const range: [number, number] =
    from == null ? spanAround(span ?? "week", today) : [msOf(from), msOf(to ?? from)];
  const [first, last] = range;
  const kind = spanOf(range);
  const days = Math.round((last - first) / DAY) + 1;
  const step = (by: number): [number, number] =>
    kind === "month"
      ? spanAround("month", by < 0 ? first - DAY : last + DAY)
      : [first + by * days * DAY, last + by * days * DAY];
  const on = today >= first && today <= last ? today : first;
  const late = param() === "late" && target.domain === TEAM_DOMAIN.domain;
  const unread = param() === "unread" && target.domain === RIVER_DOMAIN.domain;
  const now = new Date();
  return {
    range: vm(range),
    title: titleOf(range),
    span: kind,
    today_ends_ms: new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime(),
    days: Array.from({ length: days }, (_, at) => {
      const ms = first + at * DAY;
      return {
        date: dateOf(ms),
        name: words(ms, { weekday: "long", day: "numeric", month: "long" }),
        today: ms === today,
        events: has ? eventsOn(target.domain, ms) : [],
      };
    }),
    calendars: has
      ? [
          {
            folder: CALENDARS[target.domain].folder,
            id: CALENDARS[target.domain].id,
            title: CALENDARS[target.domain].title,
            url: "https://calendar.example/",
          },
        ]
      : [],
    late: late
      ? [
          {
            name: CALENDARS[target.domain].title,
            since: `${words(spanAround("week", today)[0], { weekday: "long", day: "numeric", month: "long" })}, 09:00`,
          },
        ]
      : [],
    unread: unread
      ? [
          {
            path: `calendar/agenda/club/${dateOf(first).slice(0, 7)}.json`,
            sentence: "It is damaged: it does not read as an agenda.",
          },
          {
            path: `calendar/agenda/home/${dateOf(first).slice(0, 7)}.json`,
            sentence: "It is not on this device, and the server did not bring it now.",
          },
        ]
      : [],
    ways: {
      earlier: vm(step(-1)),
      later: vm(step(1)),
      today: vm(spanAround(kind ?? "day", today)),
      day: vm(spanAround("day", on)),
      week: vm(spanAround("week", on)),
      month: vm(spanAround("month", on)),
    },
  };
}
