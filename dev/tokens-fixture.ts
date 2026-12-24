/**
 * The tokens the agents of the fixture's own drive used, for `bun run dev` (graph-modules E05 S4): two agents
 * with three models, three answers without a figure, and whose each drive is. `?tokens=away`: the server is not
 * connected and none of today is here; `?tokens=none`: nobody answered. A viewing aid; the rules are Rust's
 * (`keeper_core::hq::usage`).
 */
import type {
  DomainKind,
  DomainsAnswer,
  UsageAnswer,
  UsageInput,
  UsageSum,
} from "@/lib/core/gen/operations";
import { HOME_DOMAIN, RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";

const KINDS: [name: string, kind: DomainKind][] = [
  [RIVER_DOMAIN.domain, "personal"],
  [TEAM_DOMAIN.domain, "group"],
  [HOME_DOMAIN.domain, "general"],
];

const domains = (): DomainsAnswer => ({
  domains: KINDS.map(([name, kind]) => ({ name, displayName: name, kind })),
  left: [],
  state: "current",
});

const none = { prompt_tokens: 0, completion_tokens: 0, said: "none", total: "none" };
const tokens = (prompt_tokens: number, completion_tokens: number, said: string, total: string) => ({
  prompt_tokens,
  completion_tokens,
  said,
  total,
});

const SUMS: UsageSum[] = [
  {
    agent: "nixie",
    agent_name: "Nixie",
    model: "claude-opus-5-5",
    today: tokens(412_300, 18_500, "412k in, 18.5k out", "431k"),
    days: tokens(2_840_000, 131_000, "2.8M in, 131k out", "3M"),
  },
  {
    agent: "rudder",
    agent_name: "Rudder",
    model: "openrouter/z-ai/glm-5.3-flash",
    today: tokens(96_400, 7_200, "96.4k in, 7.2k out", "104k"),
    days: tokens(905_000, 48_800, "905k in, 48.8k out", "954k"),
  },
  {
    agent: "nixie",
    agent_name: "Nixie",
    model: "claude-haiku-5-5",
    today: none,
    days: tokens(61_000, 3_100, "61k in, 3.1k out", "64.1k"),
  },
];

function usage(input: UsageInput): UsageAnswer {
  const state = new URLSearchParams(window.location.search).get("tokens");
  const day = (back: number) => {
    const date = new Date();
    date.setDate(date.getDate() - back);
    return date.toLocaleDateString("sv");
  };
  const whole: UsageAnswer = {
    date: day(0),
    from: day(input.days - 1),
    brief: "534k tokens today",
    today: {
      tokens: tokens(508_700, 25_700, "509k in, 25.7k out", "534k"),
      unrecorded: 1,
      missing: 0,
    },
    days: {
      tokens: tokens(3_806_000, 182_900, "3.8M in, 183k out", "4M"),
      unrecorded: 3,
      missing: 0,
    },
    sums: SUMS,
    held_from: day(0).slice(0, 7),
    connected: true,
  };
  if (state === "none") {
    const nobody = { tokens: none, unrecorded: 0, missing: 0 };
    return { ...whole, brief: "none today", today: nobody, days: nobody, sums: [] };
  }
  if (state === "away") {
    const unknown = { ...none, said: "not known", total: "not known" };
    const today = { tokens: unknown, unrecorded: 0, missing: 1 };
    const sums = SUMS.map((sum) => ({ ...sum, today: unknown }));
    const days = { ...whole.days, missing: 2 };
    return { ...whole, brief: "not known today", today, days, sums, connected: false };
  }
  return whole;
}

/** What these operations answer; `undefined` for what this fixture does not know. */
export function tokensCall(operation: string, input: unknown): unknown {
  switch (operation) {
    case "accounts.domains":
      return domains();
    case "sessions.usage":
      return usage(input as UsageInput);
    default:
      return undefined;
  }
}
