/**
 * How long each drive keeps old versions and what may go by it (graph-modules E09 S5, D-97), as its page
 * (`old-versions-open.tsx`), its place (`old-versions.tsx`) and the settings of `media` and `recordings`
 * (`old-versions-settings.ts`) read it: once for all of them, so they never say two things.
 *
 * What may go, and whether it is due, is the server's to say (`files.old_versions`) and is worked out by
 * nothing here: a date is held against the time that came with it, never against this device's clock. The
 * setting is changed as a document of the drive (`old_versions_keep`), and whose that is to do Rust says.
 */
import { createStore } from "zustand/vanilla";
import { type CoreCallId, type CoreInput, coreClient, isCoreError } from "@/lib/core";
import type {
  OldFileVersion,
  OldVersionsAnswer,
  OldVersionsFolder,
  OldVersionsSum,
} from "@/lib/core/gen/operations";
import { type CountNoun, countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import { formatFileSize } from "@/lib/file-size";
import { oldVersionsKeep, oldVersionsSetting } from "@/lib/ipc/client";
import type { OldVersionsKeepVm } from "@/lib/ipc/gen/OldVersionsKeepVm";
import type { OldVersionsSettingVm } from "@/lib/ipc/gen/OldVersionsSettingVm";
import { syncErrorMessage } from "@/lib/stores/sync";
import { sharedLayer } from "./setting-layer";

const DAY_MS = 86_400_000;
const OLD: CountNoun = { one: "old version", many: "old versions" };

export const VERSIONS_AWAY =
  "The server cannot be reached, so what may go is not known. Nothing is started without it.";
export const VERSIONS_REFUSED =
  "The server does not tell you which old versions of this drive may go.";
export const VERSIONS_UNREAD = "keeper could not read which old versions of this drive may go.";
/** A server from before the question. */
export const SERVER_OLDER =
  "The server of this drive does not know this setting yet. Old versions are kept for ever there.";
export const NOT_FOLLOWED =
  "The setting of this drive, or of a connection of it, cannot be followed now. Nothing is removed until it can be.";
/** Before its documents are here, a device cannot say that nobody set anything. */
export const SETTING_AWAY =
  "For how long this drive keeps old versions is not known on this device yet.";
const SETTING_UNREAD = "Whether you may change this could not be read on this device.";
const NOT_HERE = "This drive is no longer on this device.";
const NOT_SAVED = "The setting could not be saved. Try again.";

/** One drive: what its documents say here, and what its server says of it. */
export interface DriveVersions {
  domain: string;
  server: string;
  /** `null`: the documents could not be read on this device. */
  setting: OldVersionsSettingVm | null;
  /** `null`: the server did not answer, and `failed` says why; without a `failed` it was not asked yet. */
  said: OldVersionsAnswer | null;
  failed: string | null;
}

// ── Words ────────────────────────────────────────────────────────────────────────────────────

const SCOPES: Record<OldVersionsKeepVm["scope"], string> = {
  media: "audio and video",
  all: "every file",
};
const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

export const scopeWords = (scope: OldVersionsKeepVm["scope"]): string => capital(SCOPES[scope]);

export const daysWords = (days: number): string => (days === 0 ? "For ever" : `${days} days`);

/** `90 days, audio and video`; without days of any kind `Kept for ever`. */
export const keepsWords = (keeps: OldVersionsKeepVm | null): string =>
  keeps === null || keeps.keepDays === 0
    ? "Kept for ever"
    : `${daysWords(keeps.keepDays)}, ${SCOPES[keeps.scope]}`;

/** `files/code: 7 days`, for a folder that a connection brings its files into. */
export const folderWords = ({ path, keep_days: days }: OldVersionsFolder): string =>
  `${path}: ${days == null ? "as the rest of the drive" : daysWords(days).toLowerCase()}`;

/** `214 old versions, 38 GB`. */
export const sumWords = ({ count, bytes }: OldVersionsSum): string =>
  `${countLabel(count, OLD)}, ${formatFileSize(bytes)}`;

export const dayOf = (ms: number): string =>
  new Date(ms).toLocaleDateString(undefined, { dateStyle: "medium" });

/** `in 12 days, on 4 Jan 2027`, counted from `now`, the server's own time. */
export function dueWords({ due_at_ms: at }: OldFileVersion, now: number): string {
  if (at == null) return "when its days are over";
  const days = Math.max(1, Math.ceil((at - now) / DAY_MS));
  return `in ${days} ${days === 1 ? "day" : "days"}, on ${dayOf(at)}`;
}

// ── What a drive goes by ─────────────────────────────────────────────────────────────────────

/** What a drive goes by: as its server says, or where that did not answer as this device's copy has it. */
export function goesBy({ said, setting }: DriveVersions): {
  keeps: OldVersionsKeepVm | null;
  layer: string;
  /** Why the setting is not one to go by, though there is one. */
  trouble: string | null;
} {
  if (said === null) {
    const { keeps = null, layer: whose = null, known = false } = setting ?? {};
    const trouble = known ? null : whose === null ? SETTING_AWAY : NOT_FOLLOWED;
    return { keeps, layer: sharedLayer(whose), trouble };
  }
  if (!said.known) return { keeps: null, layer: sharedLayer(null), trouble: SERVER_OLDER };
  const layer = sharedLayer(said.layer ?? null);
  if (said.setting == null) {
    return { keeps: null, layer, trouble: said.layer == null ? null : NOT_FOLLOWED };
  }
  const { keep_days: keepDays, scope } = said.setting;
  return { keeps: { keepDays, scope }, layer, trouble: null };
}

/** Why this person changes nothing of a drive's setting, in a sentence; `null` when they may try. */
export const whyFixed = ({ setting, said }: DriveVersions): string | null =>
  setting === null ? SETTING_UNREAD : said?.known === false ? SERVER_OLDER : setting.fixed;

// ── Asking ───────────────────────────────────────────────────────────────────────────────────

const log = logFailure("places.versions");

function unread(raw: unknown): string {
  if (!isCoreError(raw)) return VERSIONS_UNREAD;
  if (raw.code === "UNAVAILABLE") return VERSIONS_AWAY;
  return raw.code === "REFUSED" ? VERSIONS_REFUSED : VERSIONS_UNREAD;
}

type Page = Pick<CoreInput<"files.old_versions" & CoreCallId>, "after" | "limit">;

/** A page of what may go of one drive, as its server judged it. */
export const oldVersionsPage = (
  { domain, server }: Pick<DriveVersions, "domain" | "server">,
  page: Page,
): Promise<OldVersionsAnswer> =>
  coreClient().call("files.old_versions", { target: { server, domain }, ...page });

async function drivesHere(domain: string | null) {
  const [{ domains }, settings] = await Promise.all([
    coreClient().call("app.domains", {}),
    oldVersionsSetting(domain).catch((raw: unknown) => {
      log(raw);
      return [];
    }),
  ]);
  const place = (one: string) => {
    const at = settings.findIndex((setting) => setting.domain === one);
    return at < 0 ? settings.length : at;
  };
  return domains
    .filter((one) => domain === null || one.domain === domain)
    .sort((a, b) => place(a.domain) - place(b.domain))
    .map(({ domain, server }) => ({
      domain,
      server,
      setting: settings.find((setting) => setting.domain === domain) ?? null,
    }));
}

async function withSaid(
  drive: Pick<DriveVersions, "domain" | "server" | "setting">,
  limit: number,
): Promise<DriveVersions> {
  try {
    return { ...drive, said: await oldVersionsPage(drive, { limit }), failed: null };
  } catch (raw) {
    log(raw);
    return { ...drive, said: null, failed: unread(raw) };
  }
}

/** One drive with the first `limit` of what may go; `null` for one that is not on this device. */
export async function readDrive(domain: string, limit: number): Promise<DriveVersions | null> {
  const [drive] = await drivesHere(domain);
  return drive === undefined ? null : withSaid(drive, limit);
}

/** What the stones say, for as long as the map is open. */
export interface VersionsRead {
  /** `null` until the drives were read. */
  drives: readonly DriveVersions[] | null;
  failed: string | null;
}

export const NO_VERSIONS: VersionsRead = { drives: null, failed: null };
export const versionsStore = createStore<VersionsRead>(() => NO_VERSIONS);

let turn = 0;

/** What `find` answers, unless a later question overtook it. */
async function readBy(find: () => Promise<readonly DriveVersions[]>): Promise<void> {
  turn += 1;
  const mine = turn;
  try {
    const drives = await find();
    if (mine === turn) versionsStore.setState({ drives, failed: null });
  } catch (raw) {
    log(raw);
    // What was read before stands.
    if (mine === turn) versionsStore.setState({ failed: VERSIONS_UNREAD });
  }
}

/** Which drives there are and what their documents say here. No server is asked. */
export const listVersions = (): Promise<void> =>
  readBy(async () => (await drivesHere(null)).map((one) => ({ ...one, said: null, failed: null })));

/** Ask every drive's server anew what may go. */
export const readVersions = (): Promise<void> =>
  readBy(async () => Promise.all((await drivesHere(null)).map((one) => withSaid(one, 1))));

/** The map was closed: what is still being asked says nothing either. */
export function forgetVersions(): void {
  turn += 1;
  versionsStore.setState(NO_VERSIONS, true);
}

/**
 * Have `drive` keep old versions as `keep` says, over what it was shown to say. `refused`: why nothing was
 * changed; else it is so, or on its way.
 */
export async function keepVersions(
  { domain, setting }: Pick<DriveVersions, "domain" | "setting">,
  keep: OldVersionsKeepVm,
): Promise<{ refused: string | null; setting: OldVersionsSettingVm | null }> {
  try {
    const now = await oldVersionsKeep(domain, setting?.keeps ?? null, keep);
    if (now === null) return { refused: NOT_HERE, setting: null };
    const { keeps, fixed, said } = now;
    const taken = keeps?.keepDays === keep.keepDays && keeps.scope === keep.scope;
    return { refused: taken ? null : (fixed ?? said ?? NOT_SAVED), setting: now };
  } catch (raw) {
    log(raw);
    return { refused: syncErrorMessage(raw, NOT_SAVED), setting };
  }
}
