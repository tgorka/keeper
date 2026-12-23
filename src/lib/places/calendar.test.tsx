/**
 * The calendar on the map (D-62, graph-modules E10 S1): what the place says over plain answers, then
 * the feed against two drives with an agenda each, on the real map. The drives and their events are
 * made up (`dev/calendar-fixture.ts`).
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import RiverView from "@/components/graph-journey/river-view";
import { resetCoreClientForTest } from "@/lib/core";
import type { CalendarDaysInput, CalendarDaysVm } from "@/lib/core/gen/operations";
import { enter, NO_PINS, rig, river, settle, shellWith } from "@/test/river-map-rig";
import SNAPSHOT from "../../../catalogue/snapshot.json";
import { calendarDays } from "../../../dev/calendar-fixture";
import { growRiver, RIVER_DOMAIN, RIVER_IDS, TEAM_DOMAIN } from "../../../dev/river-fixture";
import { placesPort } from "../../../dev/river-places-fixture";
import {
  type CalendarGo,
  CalendarPlace,
  type CalendarState,
  calendarVm,
  READ_AGAIN_MS,
  SOON_MS,
} from "./calendar";
import type { DriveDays } from "./calendar-days";
import { ModuleViews } from "./feeds";
import { drawnStore, publishedPlaces, publishedStore, showPlaces } from "./published";

const openUrl = vi.hoisted(() => vi.fn(async (_: string) => {}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl }));
const failures = vi.hoisted(() => ({ said: [] as string[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => void failures.said.push(source),
}));

/** Wednesday: the week is the 21st to the 27th, and two events are today. */
const NOW = new Date(2026, 11, 23, 12, 0);
const MINE = { domain: RIVER_DOMAIN.domain, server: RIVER_DOMAIN.server };
const TEAM = { domain: TEAM_DOMAIN.domain, server: TEAM_DOMAIN.server };
const AT = [{ ...MINE, node: "x-cal" }];
const LINK = `keeper://d/${MINE.domain}/node/x-cal`;

const place = () => publishedStore.getState().places.find(({ id }) => id === "calendar");

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: NOW });
  showPlaces([]);
  drawnStore.setState({ drawn: false });
  failures.said = [];
  openUrl.mockClear();
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  vi.useRealTimers();
});

// ── What it says ─────────────────────────────────────────────────────────────────────────────

const answerOf = (at: typeof MINE, asked: Omit<CalendarDaysInput, "target"> = {}): DriveDays => {
  const days = calendarDays({ target: at, ...asked });
  if (days === undefined) throw new Error("no answer");
  return { at, days, failed: null };
};
const NOT_YET = "Its files are not all on this device yet.";
const none = (at: typeof MINE): DriveDays => ({ at, days: null, failed: NOT_YET });
const week = () => [answerOf(MINE), answerOf(TEAM)];
/** `drive` with its answer changed. */
const but = ({ at, days }: DriveDays, change: (days: CalendarDaysVm) => object): DriveDays => {
  if (days === null) throw new Error("no answer to change");
  return { at, days: { ...days, ...change(days) }, failed: null };
};

const deeds = () => ({
  show: vi.fn<CalendarGo["show"]>(async () => null),
  again: vi.fn<CalendarGo["again"]>(async () => null),
  open: vi.fn<CalendarGo["open"]>(),
});
const says = (parts: Partial<CalendarState> = {}): PlaceVm => {
  const shown = parts.shown ?? week();
  return calendarVm({ at: AT, shown, today: shown, go: deeds(), ...parts });
};
const lines = ({ face }: PlaceVm) =>
  face.rows.map(({ title, detail, drive }) =>
    [title, detail, drive?.domain].filter(Boolean).join(" | "),
  );

describe("what the calendar says", () => {
  it("is one week of both drives' events, by day, each with its drive (E10-REQ-01)", () => {
    const vm = says();
    expect(lines(vm)).toEqual([
      "Monday 21 December | 1 event",
      `Swimming | 18:00–19:00, City pool | ${MINE.domain}`,
      "Tuesday 22 December | No events",
      "Today, Wednesday 23 December | 2 events",
      `Planning | 10:00–10:45, Room 2, no answer yet | ${TEAM.domain}`,
      `Dinner with Ada | 19:30–21:00 | ${MINE.domain}`,
      "Thursday 24 December | 1 event",
      `Design review with the whole team and two guests | 14:00–15:30, Room with the long table, second floor, tentative | ${TEAM.domain}`,
      "Friday 25 December | 1 event",
      `Trip to the lake | All day | ${MINE.domain}`,
      "Saturday 26 December | 1 event",
      `Trip to the lake | All day | ${MINE.domain}`,
      "Sunday 27 December | 1 event",
      `Trip to the lake | All day | ${MINE.domain}`,
    ]);
    expect(vm.face.lead).toBe("21 to 27 December 2026");
    expect(vm.reading).toEqual({ tone: "quiet", text: "2 today", icon: "clock" });
    expect(vm.folders).toEqual([LINK]);
    // One event on three days is three rows, and no two rows are one.
    const ids = vm.face.rows.map(({ id }) => id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("marks today by a word and an icon, beside its light", () => {
    const today = says().face.rows.filter(({ tone }) => tone === "live");
    expect(today).toHaveLength(1);
    expect(today[0]).toMatchObject({ title: "Today, Wednesday 23 December", icon: "clock" });
  });

  it("offers a day, a week and a month, and the way from them, as Rust named them", () => {
    const go = deeds();
    const { face } = says({ go });
    const [span] = face.choices ?? [];
    expect(span.value).toBe("week");
    expect(span.options.map(({ label }) => label)).toEqual(["Day", "Week", "Month"]);
    // Today is among them: its own day, week or month is asked for by name.
    span.choose("month");
    expect(go.show).toHaveBeenLastCalledWith({ span: "month" });
    const act = (id: string) => face.acts.find((one) => one.id === id);
    void act("earlier")?.run();
    expect(go.show).toHaveBeenLastCalledWith({ from: "2026-12-14", to: "2026-12-20" });
    void act("later")?.run();
    expect(go.show).toHaveBeenLastCalledWith({ from: "2026-12-28", to: "2027-01-03" });
    expect(act("today")?.off).toBe("Today is among these days.");

    const later = [MINE, TEAM].map((at) => answerOf(at, { from: "2026-12-28", to: "2027-01-03" }));
    const next = says({ shown: later, today: week(), go });
    next.face.choices?.[0].choose("day");
    expect(go.show).toHaveBeenLastCalledWith({ from: "2026-12-28", to: "2026-12-28" });
    const back = next.face.acts.find(({ id }) => id === "today");
    expect(back?.off).toBeNull();
    void back?.run();
    expect(go.show).toHaveBeenLastCalledWith({ span: "week" });
    // Its flag still speaks of today.
    expect(next.reading.text).toBe("2 today");
  });

  it("lists of a month the days that have an event, and today", () => {
    const shown = [MINE, TEAM].map((at) => answerOf(at, { span: "month" }));
    const vm = says({ shown });
    const days = vm.face.rows.filter(({ inset }) => !inset).map(({ title }) => title);
    expect(days).toEqual([
      "Monday 21 December",
      "Today, Wednesday 23 December",
      "Thursday 24 December",
      "Friday 25 December",
      "Saturday 26 December",
      "Sunday 27 December",
    ]);
    expect(vm.face.lead).toBe("December 2026");
    // A month nobody has anything in says so.
    const empty = [MINE, TEAM].map((at) => answerOf(at, { from: "2027-03-01", to: "2027-03-31" }));
    const { face } = says({ shown: empty });
    expect([face.rows, face.empty]).toEqual([[], "No events in these days."]);
  });

  it("says above the days since when a calendar is not fresh (E10-REQ-06)", () => {
    const late = but(answerOf(TEAM), () => ({
      late: [{ name: "Work", since: "Monday 21 December, 09:00" }],
    }));
    const { face } = says({ shown: [answerOf(MINE), late] });
    expect(face.rows[0]).toMatchObject({
      title: "Work",
      detail: "Not fresh since Monday 21 December, 09:00",
      icon: "warning",
      tone: "warn",
      drive: TEAM,
    });
    expect(face.rows[1].title).toBe("Monday 21 December");
    // Its days stand all the same, and the other drive's says nothing.
    expect(lines(says({ shown: [answerOf(MINE), late] })).slice(1)).toEqual(lines(says()));
  });

  it("says that a tied event is cancelled, and counts it no more", () => {
    const shown = [
      but(answerOf(MINE), ({ days }) => ({
        days: days.map((day) => ({
          ...day,
          events: day.events.map((event) => ({ ...event, status: "cancelled" as const })),
        })),
      })),
      answerOf(TEAM),
    ];
    const vm = says({ shown });
    expect(lines(vm)).toContain(`Dinner with Ada | Cancelled, 19:30–21:00 | ${MINE.domain}`);
    expect(vm.reading.text).toBe("1 today");
  });

  it("names each file that did not read under the days, and a drive that gave none", () => {
    const damaged = but(answerOf(MINE), () => ({
      unread: [{ path: "calendar/agenda/club/2026-12.json", sentence: "It is damaged." }],
    }));
    const vm = says({ shown: [damaged, none(TEAM)] });
    expect(lines(vm).slice(-2)).toEqual([
      `calendar/agenda/club/2026-12.json | It is damaged. | ${MINE.domain}`,
      `The calendars of ${TEAM.domain} | ${NOT_YET} | ${TEAM.domain}`,
    ]);
    // Nothing else is hidden by it.
    expect(lines(vm)).toContain(`Dinner with Ada | 19:30–21:00 | ${MINE.domain}`);
    expect(vm.reading.text).toBe("1 today");
    expect(vm.face.acts.map(({ id }) => id)).toContain("again");
  });

  it("never says that there is nothing when nothing was read", () => {
    const vm = says({ shown: [none(MINE)] });
    expect(vm.reading).toEqual({ tone: "warn", text: "Not read", icon: "warning" });
    expect(lines(vm)).toEqual([`The calendars of ${MINE.domain} | ${NOT_YET} | ${MINE.domain}`]);
    // Neither when the drive that was read has nothing today.
    const quiet = but(answerOf(MINE), ({ days }) => ({
      days: days.map((day) => ({ ...day, events: [] })),
    }));
    expect(says({ shown: [quiet] }).reading.text).toBe("Nothing today");
    expect(says({ shown: [quiet, none(TEAM)] }).reading.text).toBe("Not read");
    expect(says({ shown: [] }).face.empty).toBe("The calendars could not be read.");
  });

  it("keeps two calendars of one id apart, and says which one an event is of", () => {
    const two = but(answerOf(MINE), ({ days, calendars }) => ({
      calendars: [...calendars, { ...calendars[0], folder: "home-2", title: "Choir" }],
      days: days.map((day) => ({
        ...day,
        events: day.events.flatMap((event) => [event, { ...event, folder: "home-2" }]),
      })),
    }));
    const vm = says({ shown: [two] });
    expect(lines(vm).slice(1, 3)).toEqual([
      `Swimming | 18:00–19:00, City pool, Home | ${MINE.domain}`,
      `Swimming | 18:00–19:00, City pool, Choir | ${MINE.domain}`,
    ]);
    const ids = [...vm.face.rows, ...vm.face.links].map(({ id }) => id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("opens an event's page, and shows one without a page all the same", () => {
    const go = deeds();
    const shown = [
      but(answerOf(MINE), ({ days }) => ({
        days: days.map((day) => ({
          ...day,
          events: day.events.map(({ url: _, ...event }) => event),
        })),
      })),
      answerOf(TEAM),
    ];
    const { face } = says({ shown, go });
    const row = (title: string) => face.rows.find((one) => one.title === title);
    expect(row("Swimming")?.target).toBeUndefined();
    const target = row("Planning")?.target;
    if (target?.to !== "elsewhere") throw new Error("it leads out of keeper");
    target.run();
    expect(go.open).toHaveBeenCalledWith("https://calendar.example/event?eid=plan");
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

/** Two drives, each asked by itself, with a node of the module in the first. */
function twoDrives(
  answer = (input: CalendarDaysInput): unknown => calendarDays(input),
  module: string | undefined = "calendar",
) {
  const transport = rig({
    domains: [RIVER_DOMAIN, TEAM_DOMAIN],
    answer: (operation, input) =>
      operation === "calendar.days" ? answer(input as CalendarDaysInput) : undefined,
  });
  growRiver.folder("x-cal", "Dates", RIVER_IDS.root, { module, priority: 1 });
  growRiver.file("x-cal", "xf-about", "About these dates");
  const asks = () =>
    transport.calls
      .filter(({ operation }) => operation === "calendar.days")
      .map(({ input }) => input as CalendarDaysInput);
  return { transport, asks };
}

const seenAlone = async () => {
  const view = render(<CalendarPlace at={AT} />);
  await act(async () => showPlaces(["calendar"]));
  await waitFor(() => expect(place()?.face.lead).toBe("21 to 27 December 2026"));
  return view;
};
const press = (id: string) =>
  act(
    async () =>
      void (await place()
        ?.face.acts.find((one) => one.id === id)
        ?.run()),
  );

describe("the feed", () => {
  it("asks each drive by itself, and joins the answers here (E10-REQ-02)", async () => {
    const { asks } = twoDrives();
    await seenAlone();
    expect(asks()).toEqual([
      { target: MINE, span: "week" },
      { target: TEAM, span: "week" },
    ]);
    await press("later");
    // The week after, and today once more for the flag; never two drives in one question.
    expect(asks().slice(2)).toEqual([
      { target: MINE, from: "2026-12-28", to: "2027-01-03" },
      { target: TEAM, from: "2026-12-28", to: "2027-01-03" },
      { target: MINE, span: "day" },
      { target: TEAM, span: "day" },
    ]);
    expect(place()?.reading.text).toBe("2 today");
  });

  it("asks no graph and changes nothing, whatever is looked at (E10-REQ-03, INV-5)", async () => {
    const { transport } = twoDrives();
    const { unmount } = await seenAlone();
    for (const id of ["later", "earlier", "earlier"]) await press(id);
    act(() => place()?.face.choices?.[0].choose("month"));
    await settle();
    unmount();
    const called = [...new Set(transport.calls.map(({ operation }) => operation))].sort();
    expect(called).toEqual(["app.domains", "calendar.days"]);
    const effects = SNAPSHOT.operations.filter(({ id }) => called.includes(id));
    expect(effects.map(({ effect }) => effect)).toEqual(["read", "read"]);
    expect(place()).toBeUndefined();
  });

  it("begins with today in a window as narrow as a phone's", async () => {
    vi.stubGlobal("innerWidth", 390);
    const { asks } = twoDrives();
    render(<CalendarPlace at={AT} />);
    await act(async () => showPlaces(["calendar"]));
    await waitFor(() => expect(place()?.face.choices?.[0].value).toBe("day"));
    expect(asks()[0]).toEqual({ target: MINE, span: "day" });
    vi.unstubAllGlobals();
  });

  it("asks nothing until somebody can see it, again while they do, and when today ends", async () => {
    vi.useFakeTimers({ now: NOW });
    const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    const { asks } = twoDrives();
    render(<CalendarPlace at={AT} />);
    act(() => showPlaces([]));
    await pass(READ_AGAIN_MS * 2);
    expect(asks()).toEqual([]);
    expect(place()?.reading.text).toBe("Loading");
    expect(place()?.folders).toEqual([LINK]);
    act(() => showPlaces(["calendar"]));
    await pass(0);
    expect(asks()).toHaveLength(2);
    await pass(READ_AGAIN_MS);
    expect(asks()).toHaveLength(4);
    act(() => showPlaces([]));
    await pass(READ_AGAIN_MS * 3);
    expect(asks()).toHaveLength(4);

    vi.setSystemTime(new Date(2026, 11, 27, 23, 59, 0));
    act(() => showPlaces(["calendar"]));
    await pass(0);
    expect(place()?.face.lead).toBe("21 to 27 December 2026");
    await pass(61_000);
    // Past midnight it is another week, and it was asked for by its name.
    expect(place()?.face.lead).toBe("28 December to 3 January 2027");
  });

  it("asks again sooner while something is missing or late, and as before once it is not", async () => {
    vi.useFakeTimers({ now: NOW });
    const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    let state: "away" | "late" | "well" = "away";
    const { asks } = twoDrives((input) => {
      if (input.target.domain !== TEAM.domain) return calendarDays(input);
      if (state === "away") throw { code: "UNAVAILABLE", message: NOT_YET };
      const late = state === "late" ? [{ name: "Work", since: "Monday 21 December, 09:00" }] : [];
      return { ...calendarDays(input), late };
    });
    render(<CalendarPlace at={AT} />);
    act(() => showPlaces(["calendar"]));
    await pass(0);
    const rows = () => (place()?.face.rows ?? []).map(({ detail }) => detail);
    expect(rows()).toContain(NOT_YET);
    state = "late";
    await pass(SOON_MS);
    expect(asks()).toHaveLength(4);
    expect(rows()[0]).toBe("Not fresh since Monday 21 December, 09:00");
    state = "well";
    await pass(SOON_MS);
    expect(asks()).toHaveLength(6);
    expect(rows()).not.toContain("Not fresh since Monday 21 December, 09:00");
    await pass(READ_AGAIN_MS - 1);
    expect(asks()).toHaveLength(6);
    await pass(1);
    expect(asks()).toHaveLength(8);
  });

  it("has its days where React mounts everything twice", async () => {
    twoDrives();
    act(() => showPlaces(["calendar"]));
    render(
      <StrictMode>
        <CalendarPlace at={AT} />
      </StrictMode>,
    );
    await waitFor(() => expect(place()?.face.lead).toBe("21 to 27 December 2026"));
  });

  it("shows the days asked for last, whichever answers come first", async () => {
    const held: (() => void)[] = [];
    const { asks } = twoDrives((input) =>
      input.from === "2026-12-28"
        ? new Promise((resolve) => {
            held.push(() => resolve(calendarDays(input)));
          })
        : calendarDays(input),
    );
    await seenAlone();
    const { acts } = place()?.face ?? { acts: [] };
    const slow = acts.find(({ id }) => id === "later")?.run();
    await waitFor(() => expect(asks()).toHaveLength(4));
    await press("earlier");
    expect(place()?.face.lead).toBe("14 to 20 December 2026");
    for (const open of held) open();
    await act(async () => void (await slow));
    expect(place()?.face.lead).toBe("14 to 20 December 2026");
  });

  it("shows the other drives when one cannot be read, and logs why", async () => {
    twoDrives((input) => {
      if (input.target.domain === TEAM.domain) throw { code: "UNAVAILABLE", message: "not open" };
      return calendarDays(input);
    });
    await seenAlone();
    expect(place()?.face.rows.some(({ title }) => title === "Swimming")).toBe(true);
    expect(failures.said).toEqual(["places.calendar"]);
  });
});

describe("the calendar on the real map", () => {
  const port = () => ({ ...placesPort([], NO_PINS), feeds: publishedPlaces, showing: showPlaces });
  const open = async () => {
    render(
      <>
        <RiverView shell={shellWith(port())} />
        <ModuleViews />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    await enter("Dates");
    const all = await within(river()).findByRole("button", { name: /All of Calendar/ });
    // What it says on its folder's stone: which days, and the way from them.
    expect(within(river()).getByText("21 to 27 December 2026")).toBeInTheDocument();
    expect(within(river()).getByRole("radio", { name: "Week" })).toBeChecked();
    fireEvent.click(all);
    await screen.findByRole("heading", { name: "Calendar" });
    return within(river()).getByRole("list", { name: "Calendar entries" });
  };

  it("draws one week with five events and the marks of two drives (E10-REQ-01)", async () => {
    twoDrives();
    const list = await open();
    const rows = [...list.querySelectorAll<HTMLElement>(".place-row")];
    const events = rows.filter((row) => row.dataset.inset !== undefined);
    const titles = new Set(
      events.map((row) => row.querySelector(".journey-face-name")?.textContent),
    );
    expect(titles.size).toBe(5);
    const marks = events.map((row) => row.querySelector(".place-row-end .sr-only")?.textContent);
    expect([...new Set(marks)].sort()).toEqual([`in ${TEAM.domain}`, `in ${MINE.domain}`]);
    expect(rows.filter((row) => row.dataset.inset === undefined)).toHaveLength(7);
    expect(within(list).getByText("Today, Wednesday 23 December")).toBeInTheDocument();

    const { violations } = await axe.run(river(), {
      rules: { "color-contrast": { enabled: false }, region: { enabled: false } },
    });
    expect(violations).toEqual([]);
  });

  it("is walked by the keyboard, and Enter opens an event's page", async () => {
    const { transport } = twoDrives();
    const list = await open();
    const row = (title: string) =>
      within(list).getByText(title).closest<HTMLElement>("[data-place-row]") as HTMLElement;
    // Every row is a stop of the list's own keys, the one with no page too.
    const picks = [...list.querySelectorAll<HTMLElement>("[data-vrow]")];
    expect(picks.length).toBe(list.querySelectorAll(".place-row").length);
    row("Today, Wednesday 23 December").focus();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" });
    expect(document.activeElement).toBe(row("Planning"));
    fireEvent.keyDown(row("Planning"), { key: "Enter" });
    expect(openUrl).toHaveBeenCalledWith("https://calendar.example/event?eid=plan");

    fireEvent.click(within(river()).getByRole("radio", { name: "Month" }));
    await within(river()).findByText("December 2026");
    const changed = new Set(
      SNAPSHOT.operations.filter(({ effect }) => effect !== "read").map(({ id }) => id),
    );
    expect(transport.calls.filter(({ operation }) => changed.has(operation))).toEqual([]);
  });

  it("is on no map where no drive has its module", async () => {
    const { asks } = twoDrives(undefined, "almanac");
    render(
      <>
        <RiverView shell={shellWith(port())} />
        <ModuleViews />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    await settle(120);
    expect(place()).toBeUndefined();
    expect(asks()).toEqual([]);
  });
});
