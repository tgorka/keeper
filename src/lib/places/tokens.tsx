/**
 * Tokens on the river map (graph-modules E05 S4, D-87): what the answers of the person's agents recorded,
 * by agent and model, for today and for seven days, on the drives' nodes of the module `tokens`. Beside the
 * sums stands what is not in them: answers without a figure, conversations that are not wholly here, and
 * T3 Code's, which keeper does not read. There is no money: keeper knows no prices.
 *
 * Rust sums and words the figures, and `graph.level` tells an agent the same reading
 * (`keeper-core-adapter/src/tokens.rs`).
 */
import { useEffect, useMemo } from "react";
import type {
  PlaceFace,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import type { UsageAnswer, UsageSum, UsageTokens } from "@/lib/core/gen/operations";
import { countLabel } from "@/lib/count-label";
import { useCompanion } from "@/lib/stores/companion";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { ago } from "./ago";
import { TOKENS_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishPlace } from "./published";
import { useSignal } from "./signals";
import {
  type DriveTokens,
  TOKENS_DAYS,
  TOKENS_EVERY_MS,
  type TokensRead,
  tokensSignal,
} from "./tokens-signal";

const ID = TOKENS_SIGN.id;

const NO_MODEL = "model not named";
const T3_NOT_READ = "T3 Code's tokens are not read";
const ANSWERS = { one: "answer", many: "answers" };
const CONVERSATIONS = { one: "conversation", many: "conversations" };
const MONTHS =
  "January February March April May June July August September October November December".split(
    " ",
  );

/** `December 2026` of `2026-12`. */
const monthName = (month: string): string => {
  const [year, number] = month.split("-");
  return `${MONTHS[Number(number) - 1] ?? number} ${year}`;
};

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

/** An answer older than two questions was not brought when its turn came. */
const isOld = (ms: number | null): ms is number => ms !== null && ms > 2 * TOKENS_EVERY_MS;

/** Whether today's sum is not known, which is another thing than nothing used. */
const unknownToday = ({ today, connected }: UsageAnswer) =>
  today.tokens.prompt_tokens + today.tokens.completion_tokens === 0 &&
  (today.missing > 0 || !connected);

/** Old words with their age before them: what they call today may be another day by now. */
const aged = (words: string, oldMs: number | null): string =>
  capital(isOld(oldMs) ? `${ago(oldMs)}: ${words}` : words);

const briefOf = ({ usage, oldMs }: DriveTokens): string =>
  usage === null ? "Not known" : aged(usage.brief, oldMs);

function reading({ drives, failed }: TokensRead): PlaceReading {
  const quiet = (text: string, unknown?: PlaceReading["unknown"]): PlaceReading => {
    return { tone: "quiet", text, icon: TOKENS_SIGN.icon, unknown };
  };
  if (drives === null)
    return failed === null ? quiet("Checking", "yet") : quiet("Not known", "now");
  // One sum of two drives is nobody's: each says its own.
  const text =
    drives.length === 1
      ? briefOf(drives[0])
      : drives.map((drive) => `${drive.domain}: ${briefOf(drive)}`).join("; ");
  const known = drives.every(({ usage }) => usage !== null && !unknownToday(usage));
  return quiet(text, known ? undefined : "now");
}

function sumRow({ domain, server }: DriveTokens, sum: UsageSum): PlaceRow {
  const { agent, agent_name: name, model, today, days } = sum;
  return {
    id: `sum:${domain}:${agent}:${model ?? ""}`,
    title: `${name}, ${model ?? NO_MODEL}`,
    detail: `Today ${today.said} · ${TOKENS_DAYS} days ${days.said}`,
    drive: { domain, server },
  };
}

/** What is not in the sums of a drive. */
function leftOut({ usage }: DriveTokens): { id: string; title: string; detail?: string }[] {
  if (usage === null) return [];
  const { days, sums, connected } = usage;
  const counted = sums.length > 0 || days.unrecorded > 0;
  return [
    ...(counted
      ? [
          {
            id: "unrecorded",
            title: `${countLabel(days.unrecorded, ANSWERS)} recorded no tokens`,
          },
        ]
      : []),
    ...(days.missing > 0
      ? [
          {
            id: "missing",
            title: `${countLabel(days.missing, CONVERSATIONS)} not wholly here`,
            detail: "Answers in them may be missing",
          },
        ]
      : []),
    ...(connected
      ? []
      : [
          {
            id: "server",
            title: "Not connected to the server",
            detail: "Newer answers may be missing",
          },
        ]),
  ];
}

/** How far back the conversations of a drive go on this device. */
function monthRow({ domain, server, usage }: DriveTokens): PlaceRow[] {
  const month = usage?.held_from ?? null;
  if (month === null) return [];
  const title = `Conversations from ${monthName(month)} on`;
  return [{ id: `month:${domain}`, title, drive: { domain, server } }];
}

export interface TokensState {
  read: TokensRead;
  /** Whether keeper stands beside T3 Code on this device. */
  t3: boolean;
  at?: readonly NodeAt[];
}

/** On the feature's own stone: every sum in full, and under them what is not in them. */
function wholeFace({ read, t3 }: TokensState): PlaceFace {
  const drives = read.drives ?? [];
  const known = read.drives !== null && drives.every(({ usage }) => usage !== null);
  const totals = drives.flatMap(({ domain, usage, failed, oldMs }) => {
    const sums =
      usage &&
      aged(
        `today ${usage.today.tokens.said}. In ${TOKENS_DAYS} days ${usage.days.tokens.said}.`,
        oldMs,
      );
    const said = [failed, sums].filter((one) => one !== null);
    return drives.length > 1 ? [`${domain}:`, ...said] : said;
  });
  return {
    lead: [read.failed, ...totals].filter((one) => one !== null).join(" ") || null,
    acts: [],
    rows: [
      ...drives.flatMap((drive) => (drive.usage?.sums ?? []).map((sum) => sumRow(drive, sum))),
      ...drives.flatMap((drive) => [
        ...leftOut(drive).map((one) => ({
          ...one,
          id: `${one.id}:${drive.domain}`,
          drive: { domain: drive.domain, server: drive.server },
        })),
        ...monthRow(drive),
      ]),
      ...(t3 ? [{ id: "t3", title: T3_NOT_READ }] : []),
    ],
    empty: known
      ? `No agent answered in the last ${TOKENS_DAYS} days.`
      : "What your agents used is not known.",
    links: drives.some(({ usage }) => usage !== null && usage.sums.length > 0)
      ? [
          {
            id: "messages",
            verb: "Recorded in",
            title: "Messages",
            icon: "mail",
            target: { to: "place", id: "messages" },
          },
        ]
      : [],
    note: read.several ? "What agents used in a drive of several people is not counted." : null,
  };
}

const shortWords = (today: UsageTokens, days: UsageTokens) =>
  `${today.total} today, ${days.total} in ${TOKENS_DAYS} days`;

/** A strip's sentence above its lines has room for so many: what more there is to say gets a line. */
const SAID_ABOVE = 2;

/**
 * On the node, whose folder has nothing else in it: a line for each sum, what went in and out as one. What
 * is not in them stands before, where no long list hides it. Each line leads to the stone that has it all.
 */
function nodeFace({ read, t3 }: TokensState): PlaceFace {
  const drives = read.drives ?? [];
  const known = read.drives !== null && drives.every(({ usage }) => usage !== null);
  const of = (domain: string) => (drives.length > 1 ? `${domain}: ` : "");
  const said = [
    ...(read.failed === null ? [] : [read.failed]),
    ...drives.flatMap((drive) =>
      [
        ...(drive.failed === null ? [] : [drive.failed]),
        ...leftOut(drive).map(({ title }) => `${title}.`),
      ].map((one) => `${of(drive.domain)}${one}`),
    ),
    ...(t3 ? [`${T3_NOT_READ}.`] : []),
  ];
  const rows = [
    ...said.slice(SAID_ABOVE).map((title) => ({ id: `said:${title}`, title })),
    ...drives.flatMap((drive) => {
      const { domain, usage } = drive;
      if (usage === null) return [];
      const sums = usage.sums.map((sum) => ({
        ...sumRow(drive, sum),
        title: `${sum.agent_name}, ${sum.model?.split("/").pop() ?? NO_MODEL}`,
        detail: shortWords(sum.today, sum.days),
      }));
      const all = {
        id: `all:${domain}`,
        title: `${of(domain)}Together`,
        detail: shortWords(usage.today.tokens, usage.days.tokens),
      };
      return [...(sums.length > 1 ? [all] : []), ...sums, ...monthRow(drive)];
    }),
  ];
  return {
    lead: said.slice(0, SAID_ABOVE).join(" ") || null,
    acts: [],
    rows: rows.map((row) => ({
      ...row,
      part: row.id,
      target: { to: "place", id: ID, own: true },
    })),
    empty: known
      ? `No agent answered in the last ${TOKENS_DAYS} days.`
      : "What your agents used is not known.",
    links: [],
  };
}

/** What Tokens is on the map now; `null` where no drive on this device is the person's alone. */
export function tokensVm(state: TokensState): PlaceVm | null {
  const { read, at = [] } = state;
  const { drives } = read;
  if (drives?.length === 0) return null;
  const isMine = (domain: string) => drives?.some((drive) => drive.domain === domain) ?? false;
  return {
    ...TOKENS_SIGN,
    // The node of a drive of several people is a folder like any other.
    folders: stonesOf(
      at.filter(({ domain }) => isMine(domain)),
      [],
    ),
    reading: reading(read),
    face: wholeFace(state),
    ties: [],
    within: (domains) => {
      const mine = (drives ?? []).filter(({ domain }) => domains.includes(domain));
      if (mine.length === 0) return null;
      const here = { ...read, drives: mine };
      return {
        reading: reading(here),
        face: nodeFace({ ...state, read: here }),
        more: (drives ?? []).length > mine.length,
      };
    },
  };
}

export function TokensPlace({ at }: Pick<NodeSlotProps, "at">) {
  const read = useSignal(tokensSignal);
  // The map's own feed of the companion asks for its switch, and hears `companion.status`.
  const t3 = useCompanion((state) => state.on) === true;
  const hidden = useHiddenViews().includes("agents");
  const vm = useMemo(() => (hidden ? null : tokensVm({ read, t3, at })), [read, t3, at, hidden]);
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
