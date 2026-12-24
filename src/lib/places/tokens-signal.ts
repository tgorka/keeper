/**
 * What the agents of the person's own drives used, as the feed of Tokens hears it (graph-modules E05 S4):
 * keeper sums it anew at each question (`sessions.usage`), from the conversations on this device. A drive of
 * several people is not asked about: what a person used is not for the others in it (D-87).
 */
import type { Live } from "@/components/graph-journey/places/contract";
import { coreClient, isCoreError } from "@/lib/core";
import type { UsageAnswer } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { polled, shared } from "./signals";

/** The days summed beside today. */
export const TOKENS_DAYS = 7;
export const TOKENS_EVERY_MS = 15_000;

/** The person's own drives could not be told from the others. */
export const DRIVES_NOT_READ = "Which drives are yours alone is not known on this device now.";
const NOT_READ = "The tokens could not be read.";
const NOT_HERE = "Your conversations with agents are not on this device yet.";

export interface DriveTokens {
  domain: string;
  server: string;
  /** The last sums, however old. */
  usage: UsageAnswer | null;
  /** Why the last question brought none. */
  failed: string | null;
  /** How old `usage` is, once a question brought no newer. */
  oldMs: number | null;
}

export interface TokensRead {
  /** The person's own drives; `null` while nobody knows which those are. */
  drives: readonly DriveTokens[] | null;
  /** This device holds a drive of several people too. */
  several: boolean;
  failed: string | null;
}

export const NO_TOKENS: TokensRead = { drives: null, several: false, failed: null };

export const tokensSignal: Live<TokensRead> = shared<TokensRead>(NO_TOKENS, (say) => {
  const last = new Map<string, { usage: UsageAnswer; atMs: number }>();
  let read = NO_TOKENS;

  const ageOf = (domain: string): number | null => {
    const atMs = last.get(domain)?.atMs;
    return atMs === undefined ? null : Date.now() - atMs;
  };
  const usageOf = async (domain: string, server: string): Promise<DriveTokens> => {
    try {
      const target = { server, domain };
      const usage = await coreClient().call("sessions.usage", { target, days: TOKENS_DAYS });
      last.set(domain, { usage, atMs: Date.now() });
      return { domain, server, usage, failed: null, oldMs: null };
    } catch (raw) {
      logFailure("places.tokens")(raw);
      const failed = isCoreError(raw) && raw.reason === "not_here" ? NOT_HERE : NOT_READ;
      const usage = last.get(domain)?.usage ?? null;
      return { domain, server, usage, failed, oldMs: ageOf(domain) };
    }
  };

  const ask = async () => {
    try {
      const { domains } = await coreClient().call("app.domains", {});
      // With no drive there is no list of whose they are.
      const known =
        domains.length === 0 ? [] : (await coreClient().call("accounts.domains", {})).domains;
      const own = new Set(known.filter(({ kind }) => kind === "personal").map(({ name }) => name));
      const mine = domains.filter(({ domain }) => own.has(domain));
      const drives = await Promise.all(mine.map(({ domain, server }) => usageOf(domain, server)));
      read = { drives, several: mine.length < domains.length, failed: null };
    } catch (raw) {
      logFailure("places.tokens.drives")(raw);
      const drives = read.drives?.map((drive) => ({ ...drive, oldMs: ageOf(drive.domain) }));
      read = { ...read, drives: drives ?? null, failed: DRIVES_NOT_READ };
    }
    say(read);
  };
  // A question that is still open says nothing new.
  return polled(["tokens", "activity"], TOKENS_EVERY_MS, ask, () => {}, true);
});
