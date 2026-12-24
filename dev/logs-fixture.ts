/**
 * The logs of the fixture's devices, for `bun run dev` (graph-modules E05 S5): this device's own, one sent
 * yesterday, and one of a device the server does not list; the old laptop sent none. `?logs=none`: the drive for logs was
 * not made yet; `?logs=away`: which were sent is not known. A viewing aid; the rules and the masks are Rust's
 * (`keeper_core::hq::logs`), so the token and the home folder here stand as Rust leaves them.
 */
import type { LogsVm } from "@/lib/ipc/gen/LogsVm";
import type { LogVm } from "@/lib/ipc/gen/LogVm";
import type { SentLogVm } from "@/lib/ipc/gen/SentLogVm";
import { RIVER_DOMAIN } from "./river-fixture";

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const param = new URLSearchParams(window.location.search).get("logs");

const log = (deviceId: string, clientId: string | null, name: string, ago: number): SentLogVm => ({
  deviceId,
  clientId,
  name,
  thisDevice: deviceId === "01JLAPTOP",
  atMs: Date.now() - ago,
});

/** The laptop and the phone of `hq_status_subscribe`, and one its server does not list any more. */
const sent = (): SentLogVm[] => [
  log("01JLAPTOP", "ana.0a1b2c3d", "keeper on laptop", 5 * 60 * MINUTE),
  log("01JPHONE", "ana.9f8e7d6c", "keeper on phone", DAY),
  log("01JTABLET", "ana.5a6b7c8d", "keeper on tablet", 40 * DAY),
];

const refused = () =>
  Promise.reject({
    code: "internal",
    message: "Logs are shown in your own drive alone.",
    accountId: null,
    retriable: false,
  });

const line = (minutes: number, level: string, text: string) =>
  `${new Date(Date.now() - minutes * MINUTE).toISOString()} ${level.padStart(5)} ${text}`;

const HERE = () => [
  line(41, "INFO", "keeper::build: keeper 9.9.9 (abc1234) starts"),
  line(40, "WARN", "keeper::sync: the server refused a request: Authorization: Bearer ***"),
  line(40, "WARN", "keeper::files: could not open ~/notes/harbour/plan.md: permission denied"),
  line(33, "INFO", "keeper::files: 214 files looked at in 1.8 s"),
  line(
    12,
    "WARN",
    "keeper::web: https://***@forge.example/walks.git?access_token=*** did not answer",
  ),
  line(9, "WARN", "<b>keeper</b>: a name with <script>alert(1)</script> in it is only text"),
  line(2, "ERROR", "keeper::recording: recording failed: the microphone was removed"),
];

export const logsHandlers: Record<string, (payload: Record<string, unknown>) => unknown> = {
  logs_list: ({ domain }): LogsVm | Promise<never> => {
    if (domain !== RIVER_DOMAIN.domain) return refused();
    const drive = param !== "none";
    const logs = !drive ? [] : param === "away" ? null : sent();
    return { hereAtMs: Date.now() - 2 * MINUTE, sent: { drive, logs } };
  },
  log_read: ({ domain, device }): LogVm | Promise<unknown> => {
    if (domain !== RIVER_DOMAIN.domain) return refused();
    if (device === null) return { lines: HERE(), more: false, atMs: Date.now() - 2 * MINUTE };
    const { name, atMs } = sent().find(({ deviceId }) => deviceId === device) ?? {};
    const lines = Array.from({ length: 500 }, (_, at) =>
      line(
        DAY / MINUTE + 500 - at,
        at % 40 === 39 ? "WARN" : "INFO",
        `keeper::${name}: line ${at + 21}`,
      ),
    );
    // As long as a fetch takes to be seen.
    return new Promise((answer) =>
      setTimeout(() => answer({ lines, more: true, atMs: atMs ?? null }), 900),
    );
  },
};
