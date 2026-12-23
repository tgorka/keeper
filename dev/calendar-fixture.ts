/**
 * The calendar's answer for `bun run dev` (D-62): two drives with an agenda each, this week's, a
 * viewing aid. Which day an event is on, what is left out and where one can go from a week are
 * Rust's (`keeper-calendar`); where the two disagree, this file is wrong.
 *
 * What is tied is this page's until it is loaded again (D-69): the talk recorded during Planning is
 * tied to it by time, Monday's walk is offered to Swimming, the first drive's journal has a page of
 * today and none of any other day, and the second's has none at all.
 *
 * `?calendar=late` has the company's calendar late since Monday; `?calendar=unread` has one file that
 * is damaged and one that is not on this device; `?calendar=failed` cannot read the second drive.
 */
import type {
  CalendarByTimeVm,
  CalendarDaysInput,
  CalendarDaysVm,
  CalendarEventAt,
  CalendarEventInput,
  CalendarEventTiesVm,
  CalendarEventVm,
  CalendarMeetingsInput,
  CalendarMeetingsVm,
  CalendarMeetingVm,
  CalendarPageInput,
  CalendarPageVm,
  CalendarRangeVm,
  CalendarSpan,
  CalendarTiedVm,
  CalendarTieInput,
  CalendarTieVm,
  CalendarUntieInput,
} from "@/lib/core/gen/operations";
import { MODULE_IDS, RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";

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

// ── What is tied, and a day's journal (D-69) ───────────────────────────────────────────────────

/** A recording of a drive, made at a time of this week. */
export interface MockRecording {
  entry: string;
  title: string;
  /** Its folder on the map. */
  node: string;
  /** Days after this week's Monday, and its times. */
  on: number;
  time: string;
}

/** The recordings the calendar knows, by drive; `dev/mock-places.ts` lists them too. */
export const TALKS: Record<string, MockRecording[]> = {
  [RIVER_DOMAIN.domain]: [
    {
      entry: "recording-harbor-walk",
      title: "harbor-walk",
      node: "mf-walk",
      on: 0,
      time: "17:20–18:25",
    },
  ],
  [TEAM_DOMAIN.domain]: [
    {
      entry: "recording-planning-talk",
      title: "planning-talk",
      node: "mt-talk",
      on: 2,
      time: "10:02–10:41",
    },
  ],
};
export const talkDate = (on: number) => dateOf(spanAround("week", todayMs())[0] + on * DAY);

interface MockTie extends CalendarTiedVm {
  domain: string;
  event: string;
  entry: string | null;
}
const planning: MockTie = {
  domain: TEAM_DOMAIN.domain,
  event: "plan",
  entry: "recording-planning-talk",
  edge: "tie-planning",
  node: "mt-talk",
  title: "planning-talk",
  kind: "recording",
  by_time: true,
  waiting: false,
};
/** The rule by time ties the first of them: `calendar.tie_by_time`, which keeper asks as it opens. */
let ties: MockTie[] = [];
let taken = new Set<string>();
let written = new Set<string>();
/** Each test begins with these: the rule was asked. */
export function resetCalendarTies(): void {
  ties = [planning];
  taken = new Set();
  written = new Set();
}

const eventOf = (domain: string, at: CalendarEventAt) =>
  eventsOn(domain, msOf(at.on)).find(({ id }) => id === at.id);

function tiesOf({ target, event: at }: CalendarEventInput): CalendarEventTiesVm | undefined {
  const event = eventOf(target.domain, at);
  if (event === undefined) return undefined;
  const near = TALKS[target.domain].filter(({ on, entry, time }) => {
    const [from, to] = time.split("–");
    const [begins, ends] = event.when.split("–");
    const meets = !event.all_day && talkDate(on) === at.on && from < ends && to > begins;
    return meets && !ties.some((tie) => tie.entry === entry);
  });
  return {
    at,
    event,
    day: words(msOf(at.on), { weekday: "long", day: "numeric", month: "long" }),
    tied: ties
      .filter((tie) => tie.domain === target.domain && tie.event === at.id)
      .map(({ domain: _, event: _of, entry: _entry, ...tie }) => tie),
    offered: near.map(({ entry, title, time }) => ({
      entry,
      title,
      when: time,
      taken_away: taken.has(`${entry}/${at.id}`),
    })),
    untieable: null,
  };
}

function meetingsOf({ target: { domain } }: CalendarMeetingsInput): CalendarMeetingsVm {
  const meeting = (id: string, on: string, tie?: MockTie): CalendarMeetingVm => {
    const { folder, id: calendar, events } = CALENDARS[domain];
    const { title = id, time = "" } = events.find((event) => event.id === id) ?? {};
    const day = words(msOf(on), { weekday: "long", day: "numeric", month: "long" });
    return {
      at: { folder, calendar, id, on },
      title,
      when: `${day}, ${time}`,
      node: tie === undefined ? null : `event-${id}`,
      edge: tie?.edge ?? null,
      by_time: tie?.by_time ?? false,
      waiting: false,
    };
  };
  const recordings = (TALKS[domain] ?? []).map(({ entry, title, on }) => {
    const date = talkDate(on);
    const tie = ties.find((one) => one.entry === entry);
    const near = eventsOn(domain, msOf(date)).filter(
      ({ id }) =>
        tie === undefined &&
        !taken.has(`${entry}/${id}`) &&
        tiesOf({
          target: { server: RIVER_DOMAIN.server, domain },
          event: { folder: "", calendar: "", id, on: date },
        })?.offered.some((offer) => offer.entry === entry),
    );
    return {
      entry,
      folder: `media/recordings/${title}`,
      meeting: tie === undefined ? null : meeting(tie.event, date, tie),
      offered: near.map(({ id }) => meeting(id, date)),
    };
  });
  return { recordings: recordings.filter((one) => one.meeting !== null || one.offered.length > 0) };
}

function tie({ target: { domain }, event, entry, node }: CalendarTieInput): CalendarTieVm {
  const talk = TALKS[domain].find((one) => one.entry === entry);
  ties = [
    ...ties,
    {
      domain,
      event: event.id,
      entry: entry ?? null,
      edge: `tie-${ties.length}-${event.id}`,
      node: talk?.node ?? node ?? "",
      title: talk?.title ?? "Harbor notes",
      kind: talk === undefined ? "page" : "recording",
      by_time: false,
      waiting: false,
    },
  ];
  return { ok: true, sentence: "Saved." };
}

function tieByTime({ target: { domain } }: CalendarMeetingsInput): CalendarByTimeVm {
  const { entry, event } = planning;
  const free = !ties.some((tie) => tie.entry === entry) && !taken.has(`${entry}/${event}`);
  if (domain !== planning.domain || !free) return { tied: 0, left: 0 };
  ties = [...ties, planning];
  return { tied: 1, left: 0 };
}

function untie({ edge }: CalendarUntieInput): CalendarTieVm {
  for (const one of ties) if (one.edge === edge) taken.add(`${one.entry}/${one.event}`);
  ties = ties.filter((one) => one.edge !== edge);
  return { ok: true, sentence: "Saved." };
}

function pageOf({ target: { domain }, date }: CalendarPageInput): CalendarPageVm {
  const name = words(msOf(date), { weekday: "long", day: "numeric", month: "long" });
  const here = dateOf(todayMs()) === date && domain === RIVER_DOMAIN.domain;
  const notes = domain === RIVER_DOMAIN.domain || written.has(`${domain}/${date}`);
  const page =
    here || written.has(`${domain}/${date}`)
      ? { title: date, node: MODULE_IDS.wiki, path: `wiki/journal/${date}.md` }
      : null;
  return {
    date,
    name,
    page,
    closed:
      page === null && !notes
        ? "This drive keeps no notes. Give it a notes folder in Files."
        : null,
  };
}

function writeDay(input: CalendarPageInput): CalendarPageVm {
  written.add(`${input.target.domain}/${input.date}`);
  return pageOf(input);
}

/** What the calendar answers `operation`; `undefined` for what it does not know. */
export function calendarCall(operation: string, input: unknown): unknown {
  switch (operation) {
    case "calendar.days":
      return calendarDays(input as CalendarDaysInput);
    case "calendar.event":
      return tiesOf(input as CalendarEventInput);
    case "calendar.meetings":
      return meetingsOf(input as CalendarMeetingsInput);
    case "calendar.tie_by_time":
      return tieByTime(input as CalendarMeetingsInput);
    case "calendar.tie":
      return tie(input as CalendarTieInput);
    case "calendar.untie":
      return untie(input as CalendarUntieInput);
    case "calendar.page":
      return pageOf(input as CalendarPageInput);
    case "calendar.write_day":
      return writeDay(input as CalendarPageInput);
    default:
      return undefined;
  }
}
