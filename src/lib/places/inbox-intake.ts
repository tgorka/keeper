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
import { filesUploadCancel, filesUploadPlan, filesUploadRun } from "@/lib/ipc/client";
import type { Collide } from "@/lib/ipc/gen/Collide";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import { classifyAddress } from "@/lib/sources/classify-address";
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

export type IntakeAsk =
  | { kind: "drive"; sources: string[]; chosen: string | null }
  | {
      kind: "collide";
      ready: ReadyInbox;
      sources: string[];
      plan: UploadPlanVm;
      chosen: Collide;
    }
  | { kind: "running"; plan: UploadPlanVm; progress: UploadProgressVm | null; runId: string }
  | { kind: "result"; summary: string; failed: readonly { name: string; why: string }[] }
  | { kind: "address"; address: string; title: string; drive: string | null };

export interface IntakeState {
  acts: PlaceAct[];
  ask: IntakeAsk | null;
  do: {
    chooseDrive(domain: string): void;
    chooseCollide(collide: Collide): void;
    setAddress(value: string): void;
    setTitle(value: string): void;
    answer(): Promise<string | null>;
    stop(): void;
    cancel(): void;
  };
}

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
      lead,
      acts: [
        {
          id: "stop-upload",
          label: "Stop after this file",
          icon: "stop",
          run: () => {
            acts.stop();
            return null;
          },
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

  // kind === "address"
  const needDrive = ready.length > 1;
  const classified = classifyAddress(ask.address);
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
    ...(needDrive
      ? {
          choices: [
            {
              id: "inbox-address-drive",
              label: "Drive",
              value: ask.drive,
              options: driveOptions(),
              choose: acts.chooseDrive,
            },
          ],
        }
      : {}),
    fields: [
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
    ],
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

  const runUpload = useCallback(
    async (
      target: ReadyInbox,
      sources: string[],
      plan: UploadPlanVm,
      collide: Collide,
    ): Promise<string | null> => {
      const runId = makeRunId();
      activeRunId.current = runId;
      put({ kind: "running", plan, progress: null, runId });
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
              put({ kind: "running", plan, progress, runId });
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
        const notices = items.flatMap((item) =>
          item.notice === undefined ? [] : [{ name: item.name, why: item.notice }],
        );
        const failed = [...refused, ...notices];
        if (failed.length > 0) {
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
      try {
        const into = target.inbox.lists.new;
        const plan = await filesUploadPlan(target.at.domain, into.drive, into.path, sources);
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
        put(null);
        return syncErrorMessage(raw, "keeper could not inspect what you picked.");
      }
    },
    [put, runUpload],
  );

  const pick = useCallback(
    async (folders: boolean): Promise<string | null> => {
      const available = readyRef.current;
      if (available.length === 0) return "No drive's inbox is ready yet.";
      try {
        const picked = await openDialog({ multiple: true, directory: folders });
        if (picked === null) return null;
        const sources = Array.isArray(picked) ? picked : [picked];
        if (sources.length === 0) return null;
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
        else if (cur?.kind === "address") put({ ...cur, drive: domain });
      },
      chooseCollide(chosen) {
        const cur = askRef.current;
        if (cur?.kind === "collide") put({ ...cur, chosen });
      },
      setAddress(address) {
        const cur = askRef.current;
        if (cur?.kind === "address") put({ ...cur, address });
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
        if (cur.kind === "address") {
          const available = readyRef.current;
          const target =
            available.length === 1
              ? available[0]
              : available.find(({ at }) => at.domain === cur.drive);
          if (target === undefined) return "Choose a drive.";
          try {
            const added = await addAddressToInbox(coreClient(), target.at, cur.address, cur.title, {
              drive: target.inbox.drive,
            });
            readAgain(target.at);
            put(null);
            return added.notice ?? null;
          } catch (raw: unknown) {
            logFailure("places.inbox.addAddress")(raw);
            return syncErrorMessage(raw, "keeper could not add this address to the inbox.");
          }
        }
        return null;
      },
      stop() {
        const id = activeRunId.current;
        if (id !== null) {
          void filesUploadCancel(id).catch(logFailure("places.inbox.uploadCancel"));
        }
      },
      cancel: () => put(null),
    }),
    [planForDrive, put, readAgain, runUpload],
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
        });
        return null;
      },
    });
    return list;
  }, [ready.length, phone, pick, put]);

  return useMemo(() => ({ acts, ask, do: actions }), [acts, ask, actions]);
}
