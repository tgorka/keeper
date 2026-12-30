/**
 * What needs the person, or just happened (epic-journey-places, E06-REQ-16, JP/AD-9): derived from
 * what keeper reads anyway and never stored, so a notice is there for exactly as long as its cause.
 * Only its ids are kept, as seen. One row a cause: what several things ask at one place is one row,
 * and it is new again as soon as one of its ids is.
 */
import type { PlaceIcon, PlaceTone } from "@/components/graph-journey/places/contract";
import { countLabel } from "@/lib/count-label";
import type { AgentApprovalVm, AgentSessionRowVm, JobsVm, WireProposalsVm } from "@/lib/ipc/client";
import type { DiskEncryptionNoticeVm } from "@/lib/ipc/gen/DiskEncryptionNoticeVm";
import type { FailureNoticeVm } from "@/lib/ipc/gen/FailureNoticeVm";
import type { FailureOperation } from "@/lib/ipc/gen/FailureOperation";
import type { HomeFaultVm } from "@/lib/ipc/gen/HomeFaultVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import type { ProposedFoldersVm } from "@/lib/ipc/gen/ProposedFoldersVm";
import type { UpdatePhase } from "@/lib/stores/update";
import { type SourceRead, sourceWarnings } from "./device-source";
import { driveName } from "./drive-name";
import type { Lead } from "./leads";
import type { Heard, RecordingMoment } from "./signals";
import {
  conflictLead,
  conflictsOf,
  conflictTitle,
  drivesHere,
  folderOf,
  type ListedDrive,
  listedDrives,
  refusedOf,
  type SyncRead,
  serverOffline,
  versionsWords,
} from "./sync-state";
import { failuresToSay, failureWords, jobName, sessionName } from "./work";

export interface Notice {
  id: string;
  /** What marking it seen marks: it is new while one of them was not seen. */
  covers: string[];
  title: string;
  detail: string | null;
  icon: PlaceIcon;
  /** `warn` needs the person; `quiet` just happened. */
  tone: Extract<PlaceTone, "warn" | "quiet">;
  /** When it began, where that is known. */
  atMs: number | null;
  domain: string | null;
  /** Where its cause is; `null` where this device hides that place. */
  lead: Lead | null;
  /** The place that raised it. */
  from: "messages" | "sync" | "activity" | "recordings" | "devices" | "settings" | null;
}

export interface NoticeSignals {
  nowMs: number;
  agents: Heard<readonly AgentSessionRowVm[]>;
  approvals: Heard<AgentApprovalVm[]>;
  proposals: Heard<WireProposalsVm>;
  /** The folders with texts a model proposed. */
  texts: Heard<ProposedFoldersVm>;
  /** The messages programs on this computer drafted. */
  drafts: Heard<readonly MessagesDraftVm[]>;
  sync: SyncRead;
  jobs: Heard<JobsVm>;
  recordings: readonly RecordingMoment[];
  /** The recording device a program serves on this computer. */
  source: SourceRead;
  update: UpdatePhase;
  failures: readonly FailureNoticeVm[];
  faults: readonly HomeFaultVm[];
  /** One-shot notice when this device's data directory lies on an unencrypted disk (E08-REQ-02). */
  diskEncryption?: DiskEncryptionNoticeVm | null;
  /** The views this device hides: a notice never leads to a place that is not there. */
  hidden: readonly string[];
}

/** More of one kind in one drive than this are one row: a bad day is not a hundred notices. */
const EACH = 5;
/** What one row marks as seen at most: the device keeps the last few hundred ids (JP/AD-2). */
const COVERS = 100;

/** `all` one by one while they are few, else the first of them and one row for the others. */
function capped(
  all: Notice[],
  rest: (count: number) => Omit<Notice, "covers" | "tone" | "atMs">,
): Notice[] {
  if (all.length <= EACH) return all;
  const left = all.slice(EACH - 1);
  const covers = left.flatMap((one) => one.covers).slice(0, COVERS);
  const { tone, atMs } = left[0];
  return [...all.slice(0, EACH - 1), { ...rest(left.length), covers, tone, atMs }];
}

const plural = (count: number, one: string, many: string) => countLabel(count, { one, many });

/** The agents that wait for an answer: a row a conversation, whatever number of things it asks. */
function agentNotices({ agents, approvals, hidden }: NoticeSignals): Notice[] {
  // Where Agents is hidden there is nowhere to answer.
  if (hidden.includes("agents")) return [];
  const asked = new Map<string, AgentApprovalVm[]>();
  for (const approval of approvals.value ?? []) {
    const key = JSON.stringify([approval.database, approval.sessionId]);
    asked.set(key, [...(asked.get(key) ?? []), approval]);
  }
  const sessions = new Map(
    (agents.value ?? []).map((row) => [JSON.stringify([row.database, row.sessionId]), row]),
  );
  const base = (database: string, sessionId: string) => ({
    id: `agent:${database}:${sessionId}`,
    icon: "agent" as const,
    tone: "warn" as const,
    domain: database,
    lead: { to: "session" as const, database, sessionId },
    from: "messages" as const,
  });
  const asking = [...asked].map(([key, all]): Notice => {
    const [first] = all;
    const session = sessions.get(key);
    const who = session?.agentName ?? "An agent";
    const about = session === undefined ? null : sessionName(session);
    const more = all.length > 1 ? `and ${all.length - 1} more` : null;
    return {
      ...base(first.database, first.sessionId),
      covers: all.map(({ id }) => `approval:${id}`),
      title: first.summary.trim() === "" ? `${who} asks` : `${who} asks: ${first.summary}`,
      detail: [more, about].filter((part) => part !== null).join(", in ") || null,
      atMs: Math.max(...all.map(({ createdAtMs }) => createdAtMs)),
    };
  });
  const needing = [...sessions]
    .filter(([key, row]) => row.attention === "needsYou" && !row.archived && !asked.has(key))
    .map(
      ([, row]): Notice => ({
        ...base(row.database, row.sessionId),
        // What it asks next is a new question.
        covers: [`agent:${row.database}:${row.sessionId}:${row.lastActivityMs}`],
        title: `${row.agentName} needs you`,
        detail: sessionName(row),
        atMs: row.lastActivityMs,
      }),
    );
  return [...asking, ...needing];
}

/** The changes a program on this computer proposed: one row, since they are decided together. */
function proposalNotices({ proposals }: NoticeSignals): Notice[] {
  const open = (proposals.value?.entries ?? []).filter(({ status }) => status === "open");
  if (open.length === 0) return [];
  const domains = [...new Set(open.map(({ domain }) => domain))];
  return [
    {
      id: "proposals",
      covers: open.map(({ proposalId }) => `proposal:${proposalId}`),
      title: `${plural(open.length, "change", "changes")} ${open.length === 1 ? "waits" : "wait"} for you`,
      detail: `Proposed by a program on this computer, in ${domains.join(", ")}`,
      icon: "pencil",
      tone: "warn",
      atMs: Math.max(...open.map(({ madeAtMs }) => madeAtMs)),
      domain: domains.length === 1 ? domains[0] : null,
      // One is opened; of several the person picks.
      lead: { to: "changes", id: open.length === 1 ? open[0].proposalId : null },
      from: null,
    },
  ];
}

/** How many texts of a folder wait for the person. */
export const textsWait = (count: number): string =>
  `${plural(count, "text", "texts")} ${count === 1 ? "waits" : "wait"} for you`;

/** The texts a model proposed: a row for each folder, since those of one are decided together. */
function textNotices({ texts }: NoticeSignals): Notice[] {
  const all = (texts.value?.folders ?? []).map(
    ({ server, id, title, domain, link, count, newest, newestAtMs }): Notice => ({
      id: `texts:${id}`,
      covers: [`texts:${id}:${newest}`],
      title: `${textsWait(count)} in ${title}`,
      detail: "A model wrote what the folder and the things in it are",
      icon: "file",
      tone: "warn",
      atMs: newestAtMs,
      domain,
      lead: { to: "texts", folder: id, domain, server, link, title },
      from: null,
    }),
  );
  return capped(all, (count) => ({
    id: "texts",
    title: `Texts wait for you in ${count} more folders`,
    detail: null,
    icon: "file",
    domain: null,
    lead: { to: "section", section: "local-api" },
    from: null,
  }));
}

/**
 * The messages programs on this computer drafted: how many wait, and the way to where each stands
 * whole. None of their words are here, and nothing is sent from here.
 */
function draftNotices({ drafts, hidden }: NoticeSignals): Notice[] {
  const all = drafts.value ?? [];
  // Where Approvals is hidden there is nowhere to read or send one.
  if (all.length === 0 || hidden.includes("approval")) return [];
  return [
    {
      id: "drafts",
      covers: all.map(({ id }) => `draft:${id}`),
      title: `${plural(all.length, "message", "messages")} ${all.length === 1 ? "waits" : "wait"} for you to send`,
      detail: "Drafted by a program on this computer",
      icon: "mail",
      tone: "warn",
      atMs: Math.max(...all.map(({ atMs }) => atMs)),
      domain: null,
      // One is opened; of several the person picks.
      lead: { to: "drafts", id: all.length === 1 ? all[0].id : null },
      from: null,
    },
  ];
}

/** The drives out of reach: one by one, or together when it is their server that is. */
function offlineNotices({ vm, offline }: SyncRead, listed: ListedDrive[], lead: Lead | null) {
  const base = { icon: "warning" as const, tone: "warn" as const, from: "sync" as const, lead };
  const cover = (domain: string) => `sync:offline:${domain}:${offline[domain]}`;
  const lost = listed.filter(({ domain }) => offline[domain.domain] !== undefined);
  const domains = [...new Set(lost.map(({ domain }) => domain))];
  if (vm !== null && lost.length > 1 && serverOffline(vm, offline)) {
    const notice: Notice = {
      ...base,
      id: "sync:offline",
      // One that comes back leaves the others as they were seen.
      covers: domains.map(({ domain }) => cover(domain)),
      title:
        lost.length === 2 ? "Both drives are offline" : `All ${lost.length} drives are offline`,
      detail: `keeper can't reach ${serverName(vm.server)}, and keeps trying`,
      atMs: Math.min(...domains.map(({ domain }) => offline[domain])),
      domain: null,
    };
    return [notice];
  }
  return domains.map(
    ({ domain, linkSentence }): Notice => ({
      ...base,
      id: cover(domain),
      covers: [cover(domain)],
      title: `${domain} is offline`,
      detail: linkSentence,
      atMs: offline[domain],
      domain,
    }),
  );
}

/** The server as a person knows it: without how it is spoken to. */
const serverName = (server: string | null): string =>
  server === null ? "the server" : server.replace(/^https?:\/\//, "").replace(/\/$/, "");

function syncNotices({ sync, hidden }: NoticeSignals): Notice[] {
  const place: Lead | null = hidden.includes("sync") ? null : { to: "place", id: "sync" };
  const here = drivesHere(sync.vm);
  const files = (sync.vm?.domains ?? []).flatMap((domain): Notice[] => {
    const base = { tone: "warn" as const, domain: domain.domain, from: "sync" as const };
    return domain.drives.flatMap((drive): Notice[] => {
      const more = (kind: string, title: string, icon: PlaceIcon) => ({
        ...base,
        id: `sync:${kind}:${domain.domain}:${drive.drive}`,
        title,
        detail: `In ${driveName({ domain: domain.domain, drive: drive.drive }, here)}`,
        icon,
        lead: place,
      });
      const conflicts = conflictsOf(domain.domain, drive).map((conflict): Notice => {
        const folder = folderOf(conflict.path);
        return {
          ...base,
          id: `sync:conflict:${conflict.key}`,
          covers: conflict.copies.map((copy) => `sync:conflict:${domain.domain}:${copy}`),
          title: `${versionsWords(conflict)} of ${conflictTitle(conflict, sync)}`,
          detail: `Changed here and on another device${folder === "" ? "" : `, in ${folder}`}`,
          icon: "conflict",
          atMs: conflict.atMs,
          lead: conflictLead(conflict, sync),
        };
      });
      const refused = refusedOf(domain, drive).map(
        ({ id, name: file, sentence }): Notice => ({
          ...base,
          id,
          covers: [id],
          title: `${file} could not be sent`,
          detail: sentence,
          icon: "warning",
          atMs: null,
          lead: place,
        }),
      );
      return [
        ...capped(conflicts, (count) =>
          more("conflicts", `${count} more files have two versions`, "conflict"),
        ),
        ...capped(refused, (count) =>
          more("refused", `${count} more files could not be sent`, "warning"),
        ),
      ];
    });
  });
  return [...offlineNotices(sync, listedDrives(sync), place), ...files];
}

function jobNotices({ jobs, nowMs }: NoticeSignals): Notice[] {
  const base = {
    icon: "job" as const,
    lead: { to: "section" as const, section: "jobs" as const },
    from: "activity" as const,
  };
  const failed = failuresToSay(jobs.value, nowMs).map(
    ({ domain, job, atMs }): Notice => ({
      ...base,
      id: `job:${job.id}`,
      covers: [`job:${job.id}`],
      title: `${jobName(job.kind)} failed`,
      detail: failureWords(job),
      tone: "warn",
      atMs,
      domain,
    }),
  );
  return capped(failed, (count) => ({
    ...base,
    id: "jobs",
    title: `${count} more jobs failed`,
    detail: null,
    domain: null,
  }));
}

function recordingNotices({ recordings, hidden }: NoticeSignals): Notice[] {
  const lead: Lead | null = hidden.includes("recordings")
    ? null
    : { to: "place", id: "recordings" };
  return recordings.map(({ id, title, saved, sentence, atMs }): Notice => {
    return {
      id: `recording:${id}`,
      covers: [`recording:${id}`],
      title: saved ? `${title} was saved` : `${title} failed`,
      detail: sentence,
      icon: "mic",
      tone: saved ? "quiet" : "warn",
      atMs,
      domain: null,
      lead,
      from: "recordings",
    };
  });
}

/** What a recording device lost, or has still to bring: new again whenever a run adds to it. */
function sourceNotices({ source }: NoticeSignals): Notice[] {
  return sourceWarnings(source).map(({ kind, atMs, name, first, rest }): Notice => {
    return {
      id: `device:${kind}`,
      covers: [`device:${kind}:${atMs}`],
      title: first.startsWith(name)
        ? first
        : `${name}: ${first.charAt(0).toLowerCase()}${first.slice(1)}`,
      detail: rest,
      icon: "warning",
      tone: "warn",
      atMs,
      domain: null,
      lead: { to: "place", id: "devices" },
      from: "devices",
    };
  });
}

function updateNotices({ update }: NoticeSignals): Notice[] {
  if (update.kind !== "available" && update.kind !== "installedNeedsRestart") return [];
  const installed = update.kind === "installedNeedsRestart";
  // The build found and the build installed are one piece of news.
  const id = `update:${update.version ?? (installed ? update.atMs : "")}`;
  return [
    {
      id,
      covers: [id],
      title:
        update.version === null ? "A new keeper is ready" : `keeper ${update.version} is ready`,
      detail: installed ? "Restart keeper to finish" : "It is installed from Settings",
      icon: "download",
      tone: "quiet",
      atMs: installed ? update.atMs : null,
      domain: null,
      lead: { to: "section", section: "about" },
      from: null,
    },
  ];
}

/** What stopped working in the background, as its own switch in Settings says it too. */
const FAILURE: Record<FailureOperation, { title: string; section: "voice" | "notifications" }> = {
  voiceRearm: { title: "keeper does not listen for its phrase", section: "voice" },
  voiceSyncedSettings: { title: "Your voice settings were not applied", section: "voice" },
  pushRegistration: { title: "Push does not reach this device", section: "notifications" },
};

function settingNotices({ failures, faults }: NoticeSignals): Notice[] {
  return [
    ...failures.map(({ operation, account, sentence }): Notice => {
      const id = `failure:${operation}:${account ?? ""}`;
      const { title, section } = FAILURE[operation];
      const lead = { to: "section" as const, section };
      const said = { id, covers: [id], title, detail: sentence, lead };
      return { ...said, icon: "warning", tone: "warn", atMs: null, domain: null, from: "settings" };
    }),
    ...faults.map(({ domain, key, sentence }): Notice => {
      const id = `setting:${domain}:${key}:${sentence}`.slice(0, 200);
      return {
        id,
        covers: [id],
        title: `A setting of ${domain} was not applied`,
        detail: sentence,
        icon: "gear",
        tone: "warn",
        atMs: null,
        domain,
        lead: { to: "place", id: "settings" },
        from: "settings",
      };
    }),
  ];
}

function diskEncryptionNotices({ diskEncryption, hidden }: NoticeSignals): Notice[] {
  if (diskEncryption == null) return [];
  return [
    {
      id: diskEncryption.id,
      covers: [diskEncryption.id],
      title: diskEncryption.title,
      detail: diskEncryption.detail,
      icon: "warning",
      tone: "warn",
      atMs: null,
      domain: null,
      lead: hidden.includes("settings") ? null : { to: "section", section: "storage" },
      from: "settings",
    },
  ];
}

/** The day a notice belongs to, in the person's own time; one without a time stands now. */
function dayOf(atMs: number | null, nowMs: number): number {
  const date = new Date(Math.min(atMs ?? nowMs, nowMs));
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

/**
 * Every notice now: the newest day first, within a day what needs the person, then the newest. One
 * without a time is today's, after those that have one.
 */
export function noticesOf(signals: NoticeSignals): Notice[] {
  const { nowMs } = signals;
  const rank = ({ tone }: Notice) => (tone === "warn" ? 0 : 1);
  return [
    ...agentNotices(signals),
    ...proposalNotices(signals),
    ...textNotices(signals),
    ...draftNotices(signals),
    ...syncNotices(signals),
    ...jobNotices(signals),
    ...recordingNotices(signals),
    ...sourceNotices(signals),
    ...updateNotices(signals),
    ...settingNotices(signals),
    ...diskEncryptionNotices(signals),
  ].sort(
    (a, b) =>
      dayOf(b.atMs, nowMs) - dayOf(a.atMs, nowMs) ||
      rank(a) - rank(b) ||
      (b.atMs ?? 0) - (a.atMs ?? 0),
  );
}

/** New while one of the things it stands for was not seen. */
export const isFresh = ({ covers }: Notice, seen: Readonly<Record<string, number>>): boolean =>
  covers.some((id) => seen[id] === undefined);
