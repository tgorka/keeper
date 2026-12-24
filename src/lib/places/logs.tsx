/**
 * The logs of the person's devices on the river map (graph-modules E05 S5, D-94): this one first, then the
 * others by name, each with its age. They stand on the nodes of the module `logs` in the person's own drive
 * alone. The stone says which logs there are; the lines of one come by the press that opens it
 * (`logs-open.tsx`), for this window and nobody else.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import type {
  PlaceAct,
  PlaceFace,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { SEND_LOG_LABEL, SEND_LOG_NEEDS_ACCOUNT } from "@/lib/device-log";
import { logFailure } from "@/lib/failure";
import { accountSendLog } from "@/lib/ipc/client";
import type { SentLogVm } from "@/lib/ipc/gen/SentLogVm";
import { useAccountStore } from "@/lib/stores/account";
import { syncErrorMessage } from "@/lib/stores/sync";
import { ago } from "./ago";
import { missingWords } from "./devices";
import { type MyDevices, myDevicesSignal, useOwnNodes } from "./devices-signal";
import { LOGS_SIGN } from "./later";
import { type LogAt, logId } from "./log-at";
import {
  type DriveLogs,
  LOGS_EVERY_MS,
  type LogsRead,
  logsSignal,
  readLogsAgain,
} from "./logs-signal";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { publishPlace } from "./published";
import { type Heard, useSignal } from "./signals";
import { settingsIn } from "./within";

const ID = LOGS_SIGN.id;
const THIS = "This device";

/** An answer older than two questions was not brought when its turn came. */
const isOld = (ms: number | null): ms is number => ms !== null && ms > 2 * LOGS_EVERY_MS;

const age = (atMs: number, nowMs: number) => ago(Math.max(0, nowMs - atMs));

function reading({ drives, failed, nowMs }: LogsRead): PlaceReading {
  const quiet = (text: string, unknown?: PlaceReading["unknown"]): PlaceReading => {
    return { tone: "quiet", text, icon: LOGS_SIGN.icon, unknown };
  };
  if (drives === null)
    return failed === null ? quiet("Checking", "yet") : quiet("Not known", "now");
  const sent = drives.map(({ logs }) => logs?.sent.logs ?? null);
  if (sent.includes(null)) return quiet("Not known", "now");
  const times = sent.flatMap((logs) => logs ?? []).map(({ atMs }) => atMs);
  const newest = Math.max(...times.filter((atMs) => atMs !== null));
  const words =
    times.length === 0
      ? "None sent"
      : `${times.length} sent${Number.isFinite(newest) ? `, newest ${age(newest, nowMs)}` : ""}`;
  const old = drives.map(({ oldMs }) => oldMs).find(isOld);
  return quiet(old === undefined ? words : `${words}, as of ${ago(old)}`);
}

/** The row of one device, which opens its log where there is one. */
function logRow(at: LogAt | null, id: string, title: string, detail: string): PlaceRow {
  const row: PlaceRow = { id, title, detail, icon: "computer", part: id };
  if (at === null) return row;
  const what = { module: ID, id: logId(at), title: `Log of ${title}` };
  return { ...row, target: { to: "open", what } };
}

function sentWords({ atMs }: SentLogVm, nowMs: number): string {
  return atMs === null ? "Sent, when is not known" : `Sent ${age(atMs, nowMs)}`;
}

/** The logs of every device the person has: this one, the others by name, and one of a device no longer known. */
function rows({ drives, nowMs }: LogsRead, mine: MyDevices | null): PlaceRow[] {
  const here = (drives ?? []).find(({ logs }) => logs !== null);
  if (drives === null || here === undefined) return [];
  // One without its device's record may be of any device: then nobody can say that one sent none.
  const known = drives.every(({ logs }) => {
    return logs?.sent.logs?.every(({ clientId }) => clientId !== null) ?? false;
  });
  const several = drives.length > 1;
  const sent = drives.flatMap(({ domain, logs }) =>
    (logs?.sent.logs ?? []).map((log) => ({ domain, log })),
  );
  const devices = mine?.devices ?? [];

  const own = devices.find(({ thisDevice }) => thisDevice);
  const name = own?.name ?? mine?.here ?? THIS;
  const wrote = here.logs?.hereAtMs ?? null;
  const wentMs = Math.max(0, ...sent.map(({ log }) => (log.thisDevice ? (log.atMs ?? 0) : 0)));
  const says = [
    ...(name === THIS ? [] : ["this device"]),
    wrote === null ? "no log written yet" : `last line ${age(wrote, nowMs)}`,
    ...(wentMs > 0 ? [`sent ${age(wentMs, nowMs)}`] : []),
  ].join(", ");
  const first = logRow(
    wrote === null ? null : { domain: here.domain, device: null },
    "log:this",
    name,
    says.charAt(0).toUpperCase() + says.slice(1),
  );

  const theirs = sent.filter(({ log }) => !log.thisDevice);
  const rowOf = ({ domain, log }: (typeof theirs)[number], title: string, more = "") => {
    const at = { domain, device: log.deviceId };
    const id = `log:${domain}/${log.deviceId}`;
    const row = logRow(at, id, title, `${sentWords(log, nowMs)}${more}`);
    return several ? { ...row, drive: { domain } } : row;
  };
  const others = devices
    .filter(({ thisDevice }) => !thisDevice)
    .flatMap(({ clientId, name: title, revoked }) => {
      const removed = revoked ? ", removed" : "";
      const logs = theirs.filter(({ log }) => log.clientId === clientId);
      if (logs.length > 0) return logs.map((one) => rowOf(one, title, removed));
      const none = known ? "No log was sent" : "Not known";
      return [logRow(null, `log:of:${clientId}`, title, `${none}${removed}`)];
    });
  const listed = new Set(devices.map(({ clientId }) => clientId));
  const unlisted = theirs
    .filter(({ log }) => log.clientId === null || !listed.has(log.clientId))
    .map((one) => rowOf(one, one.log.name?.trim() || "A device without a name"));
  return [first, ...others, ...unlisted];
}

const NOT_HERE = "Which logs your other devices sent is not known on this device yet.";
const NO_DRIVE = "No device can send its log yet: your drive for logs has not been created.";

function notes({ drives, failed }: LogsRead, mine: Heard<MyDevices>): string[] {
  const has = (is: (drive: DriveLogs) => boolean) => drives?.some(is) ?? false;
  const why = failed ?? drives?.find((drive) => drive.failed !== null)?.failed ?? null;
  return [
    ...(why === null ? [] : [why]),
    ...(has(({ logs }) => logs !== null && logs.sent.logs === null) ? [NOT_HERE] : []),
    ...(has(({ logs }) => logs?.sent.drive === false) ? [NO_DRIVE] : []),
    missingWords(mine) ?? "",
  ].filter((one) => one !== "");
}

export interface LogsState {
  read: LogsRead;
  mine: Heard<MyDevices>;
  /** Its nodes on the person's own drives. */
  at?: readonly NodeAt[];
  settings?: SettingsHere | null;
  send: PlaceAct;
  /** What came of the last press of `send`, in Rust's words. */
  said?: string | null;
}

function face({ read, mine, settings = null, send, said = null }: LogsState): PlaceFace {
  const answer = said === null ? [] : [said];
  if (settings?.face) {
    const note = [settings.face.note, ...answer].filter(Boolean).join(" ") || null;
    return { ...settings.face, acts: [send], note };
  }
  return {
    lead: "The logs of your devices, read in this window alone.",
    acts: [...(settings === null ? [] : [settings.act]), send],
    rows: rows(read, mine.value),
    empty: read.drives === null && read.failed === null ? "Looking for logs." : "No log is known.",
    links: [],
    note: [...answer, ...notes(read, mine)].join(" ") || null,
  };
}

/** The logs on the map now; `null` where no drive on this device is the person's own. */
export function logsVm(state: LogsState): PlaceVm | null {
  const { read, at = [] } = state;
  if (read.drives?.length === 0) return null;
  return {
    ...LOGS_SIGN,
    folders: stonesOf(at, []),
    reading: reading(read),
    face: face(state),
    ties: [],
    within: (domains) => {
      const drives = (read.drives ?? []).filter(({ domain }) => domains.includes(domain));
      if (drives.length === 0) return null;
      const here = { ...read, drives };
      return {
        reading: reading(here),
        face: settingsIn(face({ ...state, read: here }), domains),
      };
    },
  };
}

export function LogsPlace({ at: all }: Pick<NodeSlotProps, "at">) {
  const at = useOwnNodes(all);
  const read = useSignal(logsSignal);
  const mine = useSignal(myDevicesSignal);
  const settings = useSettingsHere(ID);
  // As in Settings: the log goes to this person under this device's name.
  const canSend = useAccountStore((s) => s.vm.identity !== null && s.vm.device !== null);
  const [said, setSaid] = useState<string | null>(null);
  const run = useCallback(async () => {
    setSaid(null);
    try {
      const { outcome, sentence } = await accountSendLog();
      if (outcome !== "sent" && outcome !== "unchanged") return sentence;
      setSaid(sentence);
      await readLogsAgain();
      return null;
    } catch (raw: unknown) {
      logFailure("places.logs.send")(raw);
      return syncErrorMessage(raw, "keeper could not send this device's log.");
    }
  }, []);
  const send = useMemo<PlaceAct>(
    () => ({
      id: "send",
      label: SEND_LOG_LABEL,
      icon: "upload",
      off: canSend ? null : SEND_LOG_NEEDS_ACCOUNT,
      run,
    }),
    [canSend, run],
  );
  const vm = useMemo(
    () => logsVm({ read, mine, at, settings, send, said }),
    [read, mine, at, settings, send, said],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
