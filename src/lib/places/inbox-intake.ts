/**
 * Picker & address intake right on the Inbox place and stone (Story 4.1: C4-REQ-01, C4-REQ-02,
 * C4-REQ-04, C4-REQ-05).
 *
 * Uses the same path-based Rust upload (`filesUploadPlan` / `filesUploadRun` / `filesUploadCancel`)
 * as the Files pane so large files and folders stream directly from disk without entering JS
 * memory, and routes web/program addresses through {@link classifyAddress} (Story 4.2 seam).
 */
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  addAddressToInbox,
  finalizeUploadedPaths,
} from "@/components/graph-journey/inbox-drop-actions";
import type { PlaceAct, PlaceFace, PlaceRow } from "@/components/graph-journey/places/contract";
import { coreClient } from "@/lib/core";
import type { Inbox, InboxFolder } from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import {
  connectionChange,
  connectionsSubscribe,
  connectionsUnsubscribe,
  filesUploadCancel,
  filesUploadPlan,
  filesUploadRun,
} from "@/lib/ipc/client";
import type { Collide } from "@/lib/ipc/gen/Collide";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import { isIpcError } from "@/lib/panel-kinds";
import { pickedFiles } from "@/lib/picked-files";
import { classifyAddress } from "@/lib/sources/classify-address";
import { type GoogleAddress, googleAddressLabel } from "@/lib/sources/google-address";
import {
  buildGoogleFollowChange,
  evaluateFollowOutcome,
  googlePickerNotice,
  inspectGoogleFollow,
  snapshotGoogleDocuments,
} from "@/lib/sources/google-follow";
import { leadToNewGoogleConnection } from "@/lib/stores/pending-connection";
import { platformStore } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";
import { driveName } from "./drive-name";
import type { InboxRead } from "./inbox";
import type { NodeAt } from "./module-nodes";

/** A drive whose inbox `new` folder is ready to receive items. */
export interface ReadyInbox {
  at: NodeAt;
  inbox: Inbox & { lists: { new: InboxFolder } };
}

export interface IntakeConnections {
  vm: ConnectionsVm | null;
  error: string | null;
}

export type IntakeAsk =
  | { kind: "drive"; sources: string[]; chosen: string | null }
  /** What was picked is looked at: nothing is sent before that ends, and never after a Cancel. */
  | { kind: "planning" }
  | {
      kind: "collide";
      ready: ReadyInbox;
      sources: string[];
      plan: UploadPlanVm;
      chosen: Collide;
    }
  | {
      kind: "running";
      plan: UploadPlanVm;
      progress: UploadProgressVm | null;
      runId: string;
      /** The person asked it to stop: the file under way still goes. */
      stopping: boolean;
      /** What they asked did not arrive: said for as long as there is something to stop. */
      stopLost?: boolean;
    }
  | { kind: "result"; summary: string; failed: readonly { name: string; why: string }[] }
  | {
      kind: "address";
      address: string;
      title: string;
      drive: string | null;
      connection: string | null;
    }
  | {
      kind: "google-follow";
      address: string;
      title: string;
      drive: string;
      google: GoogleAddress;
      connectionName: string;
      phase: "sending" | "submitted" | "refused";
      refusedSentence?: string;
    };

export interface IntakeState {
  acts: PlaceAct[];
  ask: IntakeAsk | null;
  connections: IntakeConnections;
  do: {
    chooseDrive(domain: string): void;
    chooseConnection(name: string): void;
    chooseCollide(collide: Collide): void;
    setAddress(value: string): void;
    setTitle(value: string): void;
    answer(): Promise<string | null>;
    followGoogle(): Promise<string | null>;
    connectGoogle(): null;
    stop(): Promise<string | null>;
    cancel(): void;
  };
}

const STOP_LOST = "The stop did not arrive, so it goes on. Press it again.";

function makeRunId(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
    byte.toString(16).padStart(2, "0"),
  ).join("");
}

/** Drives that have a readable `inbox/new` folder right now. */
export function readyInboxes(drives: readonly InboxRead[]): ReadyInbox[] {
  const out: ReadyInbox[] = [];
  for (const { at, held } of drives) {
    const into = held?.inbox.lists.new;
    if (held !== null && into !== undefined) {
      out.push({ at, inbox: { ...held.inbox, lists: { ...held.inbox.lists, new: into } } });
    }
  }
  return out;
}

/** What the Inbox stone displays while an intake prompt, progress, or partial-failure list is open. */
export function intakeFace(
  ask: IntakeAsk,
  ready: readonly ReadyInbox[],
  acts: IntakeState["do"],
  connections: IntakeConnections = { vm: null, error: null },
): Partial<PlaceFace> {
  const driveOptions = () => {
    const all = ready.map(({ at, inbox }) => ({ domain: at.domain, drive: inbox.drive }));
    return ready.map(({ at }, idx) => ({
      id: at.domain,
      label: driveName(all[idx], all),
      drive: { domain: at.domain, server: at.server },
    }));
  };

  if (ask.kind === "drive") {
    return {
      lead: "Which drive's inbox should this wait in?",
      choices: [
        {
          id: "inbox-drive",
          label: "Drive",
          value: ask.chosen,
          options: driveOptions(),
          choose: acts.chooseDrive,
        },
      ],
      cancel: acts.cancel,
      acts: [
        {
          id: "continue",
          label: "Add to inbox",
          icon: "upload",
          main: true,
          off: ask.chosen === null ? "Choose a drive." : null,
          run: acts.answer,
        },
      ],
      rows: [],
      empty: "",
    };
  }

  if (ask.kind === "planning") {
    return {
      lead: "Looking at what you picked…",
      cancel: acts.cancel,
      acts: [],
      rows: [],
      empty: "",
    };
  }

  if (ask.kind === "collide") {
    return {
      lead: ask.plan.question ?? `${ask.plan.summary} Some names are already in the inbox.`,
      choices: [
        {
          id: "inbox-collide",
          label: "Existing files",
          value: ask.chosen,
          options: ask.plan.choices.map((choice) => ({
            id: choice.choice,
            label: `${choice.label} — ${choice.sentence}`,
          })),
          choose: (id) => acts.chooseCollide(id as Collide),
        },
      ],
      cancel: acts.cancel,
      acts: [
        {
          id: "upload",
          label: "Add to inbox",
          icon: "upload",
          main: true,
          run: acts.answer,
        },
      ],
      rows: [],
      empty: "",
    };
  }

  if (ask.kind === "running") {
    const pct =
      ask.progress === null || ask.progress.total === 0
        ? null
        : Math.floor((ask.progress.done * 100) / ask.progress.total);
    const lead =
      ask.progress === null
        ? ask.plan.summary
        : pct === null
          ? ask.progress.sentence
          : `${ask.progress.sentence} (${pct}%)`;
    return {
      // In the lead, which the stone and the strip both show, and gone with what there is to stop.
      lead: ask.stopping
        ? `Stopping after this file. ${lead}`
        : ask.stopLost
          ? `${STOP_LOST} ${lead}`
          : lead,
      // The lead changes with every step, and is not read out.
      heard: ask.stopping ? "Stopping after this file." : ask.stopLost ? STOP_LOST : null,
      acts: [
        {
          id: "stop-upload",
          label: "Stop after this file",
          icon: "stop",
          off: ask.stopping ? "It stops after this file." : null,
          run: acts.stop,
        },
      ],
      rows: [],
      empty: "",
    };
  }

  if (ask.kind === "result") {
    const rows: PlaceRow[] = ask.failed.map((item, idx) => ({
      id: `failed:${idx}:${item.name}`,
      title: item.name,
      detail: item.why,
      icon: "warning",
      tone: "warn",
    }));
    return {
      lead: ask.summary,
      done: true,
      cancel: acts.cancel,
      acts: [],
      rows,
      empty: "",
    };
  }

  if (ask.kind === "google-follow") {
    if (ask.phase === "sending") {
      return {
        lead: `Sending to ${ask.connectionName}… keeper will confirm once the server accepts this change.`,
        // It is on its way: closing the question does not take it back.
        cancelLabel: "Close",
        cancel: acts.cancel,
        acts: [
          {
            id: "keep-link",
            label: "Keep a link",
            icon: "plus",
            off: "Waiting for the server.",
            run: acts.answer,
          },
        ],
        rows: [],
        empty: "",
      };
    }
    if (ask.phase === "refused") {
      return {
        lead: `Could not follow this ${ask.google.kind}. You can still keep a link in the inbox.`,
        cancel: acts.cancel,
        acts: [
          {
            id: "keep-link",
            label: "Keep a link",
            icon: "plus",
            main: true,
            run: acts.answer,
          },
        ],
        rows: [
          {
            id: "google-refused",
            title: ask.refusedSentence ?? "The change was refused.",
            icon: "warning",
            tone: "warn",
          },
        ],
        empty: "",
      };
    }
    const outcome = evaluateFollowOutcome(
      connections.vm,
      ask.drive,
      ask.connectionName,
      ask.google,
    );
    if (outcome.phase === "followed") {
      return {
        lead: outcome.sentence,
        done: true,
        cancel: acts.cancel,
        acts: [],
        rows: [
          {
            id: "google-picker",
            title: "Allow in Google's picker",
            detail: outcome.pickerNotice,
            icon: "warning",
            tone: "quiet",
          },
        ],
        empty: "",
      };
    }
    if (outcome.phase === "refused") {
      return {
        lead: `Could not follow this ${ask.google.kind}. You can still keep a link in the inbox.`,
        cancel: acts.cancel,
        acts: [
          {
            id: "keep-link",
            label: "Keep a link",
            icon: "plus",
            main: true,
            run: acts.answer,
          },
        ],
        rows: [
          {
            id: "google-refused",
            title: outcome.sentence,
            icon: "warning",
            tone: "warn",
          },
        ],
        empty: "",
      };
    }
    return {
      lead: outcome.sentence,
      note: outcome.phase === "waiting" ? outcome.pickerNotice : null,
      cancelLabel: "Close",
      cancel: acts.cancel,
      acts: [
        {
          id: "keep-link",
          label: "Keep a link",
          icon: "plus",
          run: acts.answer,
        },
      ],
      rows: [],
      empty: "",
    };
  }

  // kind === "address"
  const needDrive = ready.length > 1;
  const classified = classifyAddress(ask.address);
  const driveChoice = needDrive
    ? {
        id: "inbox-address-drive",
        label: "Drive",
        value: ask.drive,
        options: driveOptions(),
        choose: acts.chooseDrive,
      }
    : null;
  const fields = [
    {
      id: "inbox-address",
      label: "Address",
      value: ask.address,
      placeholder: "https://",
      change: acts.setAddress,
    },
    {
      id: "inbox-address-title",
      label: "Title",
      value: ask.title,
      placeholder: classified?.defaultTitle ?? "Optional",
      change: acts.setTitle,
    },
  ];

  if (classified?.kind === "google") {
    const { google } = classified;
    const label = googleAddressLabel(google);
    const domain = ready.length === 1 ? ready[0].at.domain : ask.drive;
    const linkOff = domain === null ? "Choose a drive." : null;
    if (domain === null) {
      return {
        lead: `Recognised ${label} (${google.include}). Choose a drive to follow it or keep a link.`,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [
          {
            id: "keep-link",
            label: "Keep a link",
            icon: "plus",
            off: linkOff,
            run: acts.answer,
          },
        ],
        rows: [],
        empty: "",
      };
    }

    const availability = inspectGoogleFollow(connections.vm, connections.error, domain, google);
    if (availability.status === "loading") {
      return {
        lead: `Recognised ${label} (${google.include}). Checking Google connections for ${domain}…`,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [{ id: "keep-link", label: "Keep a link", icon: "plus", run: acts.answer }],
        rows: [],
        empty: "",
      };
    }
    if (availability.status === "error") {
      return {
        lead: availability.message,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [
          { id: "keep-link", label: "Keep a link", icon: "plus", main: true, run: acts.answer },
        ],
        rows: [],
        empty: "",
      };
    }
    if (availability.status === "already") {
      return {
        lead: `Already followed by ${availability.connection.name} (into ${availability.connection.document.target}).`,
        note: availability.pickerNotice,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [
          { id: "keep-link", label: "Keep a link", icon: "plus", main: true, run: acts.answer },
        ],
        rows: [],
        empty: "",
      };
    }
    if (availability.status === "fixed") {
      return {
        lead: availability.reason,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [
          { id: "keep-link", label: "Keep a link", icon: "plus", main: true, run: acts.answer },
        ],
        rows: [],
        empty: "",
      };
    }
    if (availability.status === "none") {
      return {
        lead: `Recognised ${label} (${google.include}). This drive has no Google connection yet.`,
        note: availability.pickerNotice,
        ...(driveChoice === null ? {} : { choices: [driveChoice] }),
        fields,
        cancel: acts.cancel,
        acts: [
          { id: "keep-link", label: "Keep a link", icon: "plus", run: acts.answer },
          {
            id: "connect-google",
            label: "Connect Google…",
            icon: "gear",
            main: true,
            run: acts.connectGoogle,
          },
        ],
        rows: [],
        empty: "",
      };
    }

    // availability.status === "ready"
    const only = availability.connections.length === 1 ? availability.connections[0] : null;
    const selected =
      only ?? availability.connections.find((one) => one.name === ask.connection) ?? null;
    const choices = [
      ...(driveChoice === null ? [] : [driveChoice]),
      ...(only === null
        ? [
            {
              id: "inbox-google-connection",
              label: "Google connection",
              value: ask.connection,
              options: availability.connections.map((one) => ({
                id: one.name,
                label: `${one.name} — ${one.document.account}, into ${one.document.target}`,
              })),
              choose: acts.chooseConnection,
            },
          ]
        : []),
    ];
    return {
      lead:
        only !== null
          ? `Recognised ${label} (${google.include}). Follow in ${only.name} (into ${only.document.target}), or keep a link?`
          : `Recognised ${label} (${google.include}). Choose a Google connection to follow it, or keep a link.`,
      note: googlePickerNotice(google.kind, selected ?? undefined),
      ...(choices.length === 0 ? {} : { choices }),
      fields,
      cancel: acts.cancel,
      acts: [
        { id: "keep-link", label: "Keep a link", icon: "plus", run: acts.answer },
        {
          id: "follow-google",
          label: "Follow",
          icon: "check",
          main: true,
          off: selected === null ? "Choose a Google connection." : null,
          run: acts.followGoogle,
        },
      ],
      rows: [],
      empty: "",
    };
  }

  const off =
    ask.address.trim() === ""
      ? "Enter a web address."
      : classified === null
        ? "Enter a valid web or program address."
        : needDrive && ask.drive === null
          ? "Choose a drive."
          : null;
  return {
    lead: "Add a web address to the inbox.",
    ...(driveChoice === null ? {} : { choices: [driveChoice] }),
    fields,
    cancel: acts.cancel,
    acts: [
      {
        id: "add-address-submit",
        label: "Add",
        icon: "plus",
        main: true,
        off,
        run: acts.answer,
      },
    ],
    rows: [],
    empty: "",
  };
}

/** Interactive picker and address intake state for `InboxPlace`. */
export function useInboxIntake(
  drives: readonly InboxRead[],
  readAgain: (at: NodeAt) => void,
): IntakeState {
  const ready = useMemo(() => readyInboxes(drives), [drives]);
  const readyRef = useRef(ready);
  readyRef.current = ready;

  const [ask, setAsk] = useState<IntakeAsk | null>(null);
  const askRef = useRef(ask);
  const put = useCallback((next: IntakeAsk | null) => {
    askRef.current = next;
    setAsk(next);
  }, []);
  const activeRunId = useRef<string | null>(null);
  // Of the run under way, also while its question is away with an inbox that cannot be read.
  const stopRef = useRef<"asked" | "lost" | null>(null);
  // Which answer is at work. A Cancel ends it: what it still waits for changes nothing any more.
  const turn = useRef(0);
  const end = useRef<() => void>(() => {});
  const begin = useCallback(() => {
    turn.current += 1;
    const mine = turn.current;
    const ended = new Promise<null>((done) => {
      end.current = () => done(null);
    });
    return { takenBack: () => turn.current !== mine, ended };
  }, []);

  const [connections, setConnections] = useState<IntakeConnections>({ vm: null, error: null });
  const connectionsRef = useRef(connections);
  connectionsRef.current = connections;
  const snapshotsRef = useRef<Map<string, Map<string, ConnectionDocumentVm>>>(new Map());

  const needsConnections = useMemo(() => {
    if (ask === null) return false;
    if (ask.kind === "google-follow") return true;
    if (ask.kind === "address") return classifyAddress(ask.address)?.kind === "google";
    return false;
  }, [ask]);

  useEffect(() => {
    if (!needsConnections) {
      snapshotsRef.current.clear();
      setConnections({ vm: null, error: null });
      return;
    }
    let active = true;
    let subId: string | null = null;
    const ended = logFailure("places.inbox.connections.close");
    connectionsSubscribe((vm) => {
      if (!active) return;
      for (const drive of vm.drives) {
        if (!snapshotsRef.current.has(drive.domain)) {
          snapshotsRef.current.set(drive.domain, snapshotGoogleDocuments(drive));
        }
      }
      setConnections({ vm, error: null });
    }).then(
      (opened) => {
        if (active) subId = opened;
        else connectionsUnsubscribe(opened).catch(ended);
      },
      (raw: unknown) => {
        if (!active) return;
        if (isIpcError(raw) && raw.code === "unsupported") {
          setConnections({ vm: { drives: [], shapes: [] }, error: null });
          return;
        }
        logFailure("places.inbox.connections")(raw);
        setConnections({
          vm: null,
          error: syncErrorMessage(raw, "What your drives follow could not be read."),
        });
      },
    );
    return () => {
      active = false;
      if (subId !== null) connectionsUnsubscribe(subId).catch(ended);
    };
  }, [needsConnections]);

  const runUpload = useCallback(
    async (
      target: ReadyInbox,
      sources: string[],
      plan: UploadPlanVm,
      collide: Collide,
    ): Promise<string | null> => {
      const runId = makeRunId();
      activeRunId.current = runId;
      stopRef.current = null;
      put({ kind: "running", plan, progress: null, runId, stopping: false });
      const stopping = () => activeRunId.current === runId && stopRef.current === "asked";
      try {
        const into = target.inbox.lists.new;
        const run = await filesUploadRun(
          target.at.domain,
          into.drive,
          into.path,
          sources,
          collide,
          runId,
          (progress) => {
            if (activeRunId.current === runId) {
              put({
                kind: "running",
                plan,
                progress,
                runId,
                stopping: stopping(),
                stopLost: stopRef.current === "lost",
              });
            }
          },
        );
        const { items, refused } = await finalizeUploadedPaths(
          coreClient(),
          target.at,
          { folder: into, meantFor: null, waits: true },
          run,
        );
        readAgain(target.at);
        // Asked last: it can be pressed until the files are on the map too.
        const stopped = run.cancelled || stopping();
        const notices = items.flatMap((item) =>
          item.notice === undefined ? [] : [{ name: item.name, why: item.notice }],
        );
        const failed = [...refused, ...notices];
        // Stopped, it says what went all the same.
        if (failed.length > 0 || stopped) {
          put({ kind: "result", summary: run.summary, failed });
        } else {
          put(null);
        }
        return null;
      } catch (raw: unknown) {
        logFailure("places.inbox.uploadRun")(raw);
        put(null);
        return syncErrorMessage(raw, "keeper could not add those items to the inbox.");
      } finally {
        if (activeRunId.current === runId) activeRunId.current = null;
      }
    },
    [put, readAgain],
  );

  const planForDrive = useCallback(
    async (target: ReadyInbox, sources: string[]): Promise<string | null> => {
      const { takenBack, ended } = begin();
      put({ kind: "planning" });
      try {
        const into = target.inbox.lists.new;
        // A Cancel ends the wait too, so that something else can be picked at once.
        const plan = await Promise.race([
          filesUploadPlan(target.at.domain, into.drive, into.path, sources),
          ended,
        ]);
        if (plan === null || takenBack()) return null;
        if (plan.refusal !== null) {
          put(null);
          return plan.refusal;
        }
        const totalIncoming = plan.files + (plan.folders ?? 0);
        if (totalIncoming === 0) {
          const failed = plan.items
            .filter((item) => item.refusal !== null)
            .map((item) => ({ name: item.target, why: item.refusal ?? "Not uploaded." }));
          if (failed.length > 0) {
            put({ kind: "result", summary: plan.summary, failed });
            return null;
          }
          put(null);
          return plan.summary;
        }
        if (plan.collisions > 0) {
          put({ kind: "collide", ready: target, sources, plan, chosen: "keep_both" });
          return null;
        }
        return await runUpload(target, sources, plan, "keep_both");
      } catch (raw: unknown) {
        logFailure("places.inbox.uploadPlan")(raw);
        if (takenBack()) return null;
        put(null);
        return syncErrorMessage(raw, "keeper could not inspect what you picked.");
      }
    },
    [begin, put, runUpload],
  );

  const pick = useCallback(
    async (folders: boolean): Promise<string | null> => {
      const available = readyRef.current;
      if (available.length === 0) return "No drive's inbox is ready yet.";
      try {
        const sources = await pickedFiles(await openDialog({ multiple: true, directory: folders }));
        if (sources === null) return null;
        if (available.length > 1) {
          put({ kind: "drive", sources, chosen: null });
          return null;
        }
        return await planForDrive(available[0], sources);
      } catch (raw: unknown) {
        logFailure("places.inbox.pick")(raw);
        return syncErrorMessage(raw, "keeper could not open the file picker.");
      }
    },
    [planForDrive, put],
  );

  const actions = useMemo<IntakeState["do"]>(
    () => ({
      chooseDrive(domain) {
        const cur = askRef.current;
        if (cur?.kind === "drive") put({ ...cur, chosen: domain });
        else if (cur?.kind === "address") put({ ...cur, drive: domain, connection: null });
      },
      chooseConnection(name) {
        const cur = askRef.current;
        if (cur?.kind === "address") put({ ...cur, connection: name });
      },
      chooseCollide(chosen) {
        const cur = askRef.current;
        if (cur?.kind === "collide") put({ ...cur, chosen });
      },
      setAddress(address) {
        const cur = askRef.current;
        if (cur?.kind === "address") put({ ...cur, address, connection: null });
      },
      setTitle(title) {
        const cur = askRef.current;
        if (cur?.kind === "address") put({ ...cur, title });
      },
      async answer() {
        const cur = askRef.current;
        if (cur === null) return null;
        if (cur.kind === "drive") {
          const target = readyRef.current.find(({ at }) => at.domain === cur.chosen);
          if (target === undefined) return "Choose a drive.";
          return planForDrive(target, cur.sources);
        }
        if (cur.kind === "collide") {
          return runUpload(cur.ready, cur.sources, cur.plan, cur.chosen);
        }
        if (cur.kind === "address" || cur.kind === "google-follow") {
          const available = readyRef.current;
          const domain = cur.kind === "google-follow" ? cur.drive : cur.drive;
          const target =
            available.length === 1
              ? available[0]
              : available.find(({ at }) => at.domain === domain);
          if (target === undefined) return "Choose a drive.";
          const { takenBack } = begin();
          let sent = false;
          try {
            const added = await addAddressToInbox(coreClient(), target.at, cur.address, cur.title, {
              drive: target.inbox.drive,
              // Asked right before it goes, and at no other moment.
              takenBack() {
                sent = !takenBack();
                return !sent;
              },
            });
            if (added === null) return null;
            readAgain(target.at);
            if (takenBack()) {
              const went = `“${added.title}” had already been sent when you cancelled.`;
              return [went, added.sentence, added.notice].filter(Boolean).join(" ");
            }
            put(null);
            return added.notice ?? null;
          } catch (raw: unknown) {
            logFailure("places.inbox.addAddress")(raw);
            const why = syncErrorMessage(raw, "keeper could not add this address to the inbox.");
            if (!takenBack()) return why;
            if (!sent) return null;
            const what = cur.title.trim() || cur.address.trim();
            return `“${what}” had already been sent when you cancelled. ${why}`;
          }
        }
        return null;
      },
      async followGoogle() {
        const cur = askRef.current;
        if (cur?.kind !== "address") return null;
        const classified = classifyAddress(cur.address);
        if (classified?.kind !== "google") return null;
        const available = readyRef.current;
        const target =
          available.length === 1
            ? available[0]
            : available.find(({ at }) => at.domain === cur.drive);
        if (target === undefined) return "Choose a drive.";
        const domain = target.at.domain;
        const { vm, error } = connectionsRef.current;
        const availability = inspectGoogleFollow(vm, error, domain, classified.google);
        if (availability.status !== "ready") return null;
        const conn =
          availability.connections.length === 1
            ? availability.connections[0]
            : availability.connections.find((one) => one.name === cur.connection);
        if (conn === undefined) return "Choose a Google connection.";
        const was = snapshotsRef.current.get(domain)?.get(conn.name) ?? conn.document;
        const change = buildGoogleFollowChange(conn.name, was, classified.google);
        if (change === null) return null;
        put({
          kind: "google-follow",
          address: classified.address,
          title: cur.title,
          drive: domain,
          google: classified.google,
          connectionName: conn.name,
          phase: "sending",
        });
        try {
          const refused = await connectionChange(domain, change);
          const now = askRef.current;
          if (now?.kind !== "google-follow" || now.connectionName !== conn.name) {
            // The question was closed: only that it did not happen is still to be said.
            return refused === null ? null : `${conn.name}: ${refused.sentence}`;
          }
          if (refused !== null) {
            put({ ...now, phase: "refused", refusedSentence: refused.sentence });
          } else {
            put({ ...now, phase: "submitted" });
          }
          return null;
        } catch (raw: unknown) {
          logFailure("places.inbox.followGoogle")(raw);
          const sentence = syncErrorMessage(raw, "The connection could not be updated.");
          const now = askRef.current;
          if (now?.kind === "google-follow" && now.connectionName === conn.name) {
            put({ ...now, phase: "refused", refusedSentence: sentence });
            return null;
          }
          return `${conn.name}: ${sentence}`;
        }
      },
      connectGoogle() {
        const cur = askRef.current;
        if (cur?.kind !== "address") return null;
        const classified = classifyAddress(cur.address);
        if (classified?.kind !== "google") return null;
        const available = readyRef.current;
        const target =
          available.length === 1
            ? available[0]
            : available.find(({ at }) => at.domain === cur.drive);
        if (target === undefined) return null;
        const opened = leadToNewGoogleConnection({
          domain: target.at.domain,
          provider: "google",
          include: classified.google.include,
          address: classified.address,
          googleKind: classified.google.kind,
        });
        if (opened) put(null);
        return null;
      },
      async stop() {
        const id = activeRunId.current;
        const cur = askRef.current;
        if (cur?.kind === "running") put({ ...cur, stopping: true, stopLost: false });
        if (id === null) return null;
        stopRef.current = "asked";
        try {
          await filesUploadCancel(id);
          return null;
        } catch (raw: unknown) {
          logFailure("places.inbox.uploadCancel")(raw);
          if (activeRunId.current === id) stopRef.current = "lost";
          const now = askRef.current;
          if (now?.kind !== "running" || now.runId !== id) return null;
          put({ ...now, stopping: false, stopLost: true });
          return null;
        }
      },
      cancel() {
        turn.current += 1;
        end.current();
        put(null);
      },
    }),
    [begin, planForDrive, put, readAgain, runUpload],
  );

  // Close drive-specific prompt if all drives disappear.
  useEffect(() => {
    if (ask !== null && ready.length === 0 && ask.kind !== "result") put(null);
  }, [ask, ready.length, put]);

  const phone = platformStore.getState().disclosure !== null;
  const acts = useMemo<PlaceAct[]>(() => {
    if (ready.length === 0) return [];
    const list: PlaceAct[] = [
      { id: "add-files", label: "Add files…", icon: "upload", run: () => pick(false) },
    ];
    if (!phone) {
      list.push({ id: "add-folder", label: "Add folder…", icon: "folder", run: () => pick(true) });
    }
    list.push({
      id: "add-address",
      label: "Add address…",
      icon: "plus",
      run: () => {
        const available = readyRef.current;
        put({
          kind: "address",
          address: "",
          title: "",
          drive: available.length === 1 ? available[0].at.domain : null,
          connection: null,
        });
        return null;
      },
    });
    return list;
  }, [ready.length, phone, pick, put]);

  return useMemo(
    () => ({ acts, ask, connections, do: actions }),
    [acts, ask, connections, actions],
  );
}
