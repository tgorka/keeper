/**
 * Settings › Sync & drives › Connections (graph-modules E11 S5, D-88): what each drive follows outside
 * keeper, to add, change and take away. How the runs go is on the map, under Sync; each connection's
 * state stands here in one line too.
 *
 * Every fact, refusal and sentence about a document is Rust's (`ConnectionsVm`). A drive whose connections
 * are not this person's to change shows them all the same, with the reason; one this keeper cannot read is
 * shown as it stands, and nothing here writes over it. The section renders nothing where no drive has one
 * and none may be made.
 */
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { ConnectionForm } from "@/components/settings/connection-form";
import { Button } from "@/components/ui/button";
import { useConnections } from "@/hooks/use-connections";
import { connectionState, EVERY_WORDS, PROVIDER_NAME } from "@/lib/connections";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import { connectionChange } from "@/lib/ipc/client";
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionRefusedVm } from "@/lib/ipc/gen/ConnectionRefusedVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import {
  clearPendingConnection,
  type PendingConnectionDraft,
  pendingConnectionStore,
} from "@/lib/stores/pending-connection";
import { syncErrorMessage } from "@/lib/stores/sync";

export const CONNECTIONS_TITLE = "Connections";
export const CONNECTIONS_NOTE =
  "What a drive follows outside keeper. A runner, one machine you name, brings it into one folder and keeps it up to date. Only an owner of the drive changes this, and the runs are on the map, under Sync.";
export const CONNECTIONS_READING = "Reading what your drives follow…";

const SOURCES = { one: "source", many: "sources" };

/** What it does, in one line. */
function summary({ provider, account, include, every, runner, target }: ConnectionDocumentVm) {
  const what =
    provider === "omi"
      ? "everything"
      : include.length === 1
        ? include[0]
        : countLabel(include.length, SOURCES);
  return `${PROVIDER_NAME[provider]}, ${account}: ${what} into ${target}, ${EVERY_WORDS[every]}, by ${runner}`;
}

type Send = (change: ConnectionChange) => Promise<ConnectionRefusedVm | null>;

interface ConnectionProps {
  one: ConnectionVm;
  drive: DriveConnectionsVm;
  /** Whether this person may change it. */
  open: boolean;
  shapes: readonly RegExp[];
  send: Send;
  /** It was taken away: what it was, to be put back. */
  onGone(gone: Gone): void;
}

function Connection({ one, drive, open, shapes, send, onGone }: ConnectionProps) {
  const { name, document, unread } = one;
  const id = useId();
  const [doing, setDoing] = useState<"change" | "remove" | null>(null);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const buttons = useRef<HTMLSpanElement>(null);
  const question = useRef<HTMLDivElement>(null);
  const state = connectionState(one, drive.current);
  const trouble = state.kind === "late" || state.kind === "failed";

  useEffect(() => {
    // The button that was pressed is gone: the question is heard, and its answers are next.
    if (doing === "remove") question.current?.focus();
  }, [doing]);
  const begin = (what: "change" | "remove") => {
    setRefused(null);
    setDoing(what);
  };
  const close = () => {
    const was = doing;
    setDoing(null);
    // What had the focus goes: it comes back to the button the person came from.
    requestAnimationFrame(() =>
      buttons.current?.querySelector<HTMLElement>(`[data-does="${was}"]`)?.focus(),
    );
  };
  const remove = async () => {
    setBusy(true);
    const why = await send({ kind: "remove", name });
    setBusy(false);
    setDoing(null);
    setRefused(why?.sentence ?? null);
    if (why === null) onGone({ name, document });
  };

  return (
    <li
      data-connection={name}
      aria-labelledby={`${id}-name`}
      className="flex min-w-0 flex-col gap-1 rounded-md border px-3 py-2 [overflow-wrap:anywhere]"
    >
      <div className="flex min-w-0 flex-wrap items-start gap-x-3 gap-y-1">
        <div className="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
          <span id={`${id}-name`} className="font-medium">
            {name}
          </span>
          {document !== null && (
            <span className="text-muted-foreground text-xs">{summary(document)}</span>
          )}
          {document?.secret != null && (
            <span className="text-muted-foreground text-xs">
              Its secret is at {document.secret}
            </span>
          )}
          {unread === null && (
            <span className={trouble ? "text-destructive text-xs" : "text-xs"}>{state.words}</span>
          )}
        </div>
        {open && doing === null && (
          <span ref={buttons} className="flex shrink-0 gap-1">
            {document !== null && (
              <Button
                data-does="change"
                type="button"
                size="sm"
                variant="ghost"
                aria-label={`Change ${name}`}
                onClick={() => begin("change")}
              >
                Change
              </Button>
            )}
            <Button
              data-does="remove"
              type="button"
              size="sm"
              variant="ghost"
              aria-label={`Remove ${name}`}
              onClick={() => begin("remove")}
            >
              Remove
            </Button>
          </span>
        )}
      </div>
      {one.targetMissing && (
        <p className="text-destructive text-xs">
          There is no folder {document?.target} in this drive. Make it first: a runner never does.
        </p>
      )}
      {unread !== null && (
        <>
          <p className="text-xs">
            {unread.sentence} It is shown as it stands, and not changed here.
          </p>
          {unread.text !== null && (
            <pre className="max-h-48 min-w-0 overflow-auto rounded-md bg-muted p-2 font-mono text-xs">
              {unread.text}
            </pre>
          )}
        </>
      )}
      {(refused ?? one.said) !== null && (
        <p role="status" className="text-xs">
          {refused ?? one.said}
        </p>
      )}
      {doing === "change" && document !== null && (
        <ConnectionForm of={{ name, document }} shapes={shapes} send={send} onClose={close} />
      )}
      {doing === "remove" && (
        // biome-ignore lint/a11y/useSemanticElements: a question in its row, not a set of fields.
        <div
          ref={question}
          role="group"
          tabIndex={-1}
          aria-label={`Remove ${name}?`}
          aria-describedby={`${id}-ends`}
          className="flex flex-col gap-2 text-xs outline-none"
        >
          <p id={`${id}-ends`}>
            {document === null
              ? "Its text goes and cannot be put back from here. The files it brought stay."
              : `Its runs end. The files it brought stay in ${document.target}.`}
          </p>
          <span className="flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              variant="destructive"
              disabled={busy}
              onClick={() => void remove()}
            >
              {busy ? "Removing…" : "Remove it"}
            </Button>
            <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={close}>
              Keep it
            </Button>
          </span>
        </div>
      )}
    </li>
  );
}

/** A connection that was taken away here, and what it said. */
interface Gone {
  name: string;
  document: ConnectionDocumentVm | null;
}

function Drive({
  drive,
  shapes,
  pending,
}: {
  drive: DriveConnectionsVm;
  shapes: readonly RegExp[];
  pending: PendingConnectionDraft | null;
}) {
  const id = useId();
  const { domain, displayName, connections, fixed, again, said } = drive;
  const [adding, setAdding] = useState(false);
  const [prefill, setPrefill] = useState<PendingConnectionDraft | null>(null);
  const [gone, setGone] = useState<Gone | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  /** The person tries in spite of what the server said of them once. */
  const [trying, setTrying] = useState(false);
  const add = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (fixed === null) setTrying(false);
  }, [fixed]);
  const open = fixed === null || (again && trying);

  useEffect(() => {
    if (pending === null || pending.domain !== domain || !open) return;
    setPrefill(pending);
    setAdding(true);
    clearPendingConnection();
  }, [pending, domain, open]);

  const send: Send = async (change) => {
    setGone(null);
    setFailed(null);
    try {
      return await connectionChange(domain, change);
    } catch (raw: unknown) {
      logFailure("settings.connections.change")(raw);
      return { key: null, sentence: syncErrorMessage(raw, "The change could not be saved.") };
    }
  };
  const putBack = async ({ name, document }: Gone) => {
    if (document === null) return;
    const why = await send({ kind: "add", name, document });
    if (why === null) return;
    // What it said is kept nowhere else.
    setGone({ name, document });
    setFailed(why.sentence);
  };

  return (
    <section
      aria-labelledby={`${id}-name`}
      data-domain={domain}
      className="flex min-w-0 flex-col gap-2"
    >
      <h4 id={`${id}-name`} className="font-medium">
        {displayName}
      </h4>
      {fixed !== null && (
        <p className="flex flex-wrap items-center gap-2 text-muted-foreground text-xs">
          {fixed}
          {again && !trying && (
            <Button type="button" size="sm" variant="ghost" onClick={() => setTrying(true)}>
              I am now, try again
            </Button>
          )}
        </p>
      )}
      {fixed !== null && pending !== null && pending.domain === domain && (
        <p className="text-muted-foreground text-xs [overflow-wrap:anywhere]">
          Kept address: {pending.address} ({pending.include})
        </p>
      )}
      {connections.length === 0 ? (
        <p className="text-muted-foreground text-xs">This drive follows nothing outside keeper.</p>
      ) : (
        <ul aria-label={`Connections of ${displayName}`} className="flex min-w-0 flex-col gap-2">
          {connections.map((one) => (
            <Connection
              key={one.name}
              one={one}
              drive={drive}
              open={open}
              shapes={shapes}
              send={send}
              onGone={setGone}
            />
          ))}
        </ul>
      )}
      {gone !== null && !connections.some(({ name }) => name === gone.name) && (
        <p role="status" className="flex flex-wrap items-center gap-2 text-xs">
          {gone.name} was removed.
          {gone.document !== null && (
            <Button type="button" size="sm" variant="ghost" onClick={() => void putBack(gone)}>
              Put it back
            </Button>
          )}
        </p>
      )}
      {(failed ?? said) !== null && (
        <p role="status" className="text-xs [overflow-wrap:anywhere]">
          {failed ?? said}
        </p>
      )}
      {adding && (
        // Also once the server said that they are no owner: what they typed is not thrown away.
        <ConnectionForm
          key={prefill === null ? "new" : `prefill:${prefill.include}`}
          of={null}
          initial={prefill ?? undefined}
          shapes={shapes}
          send={send}
          onClose={() => {
            setAdding(false);
            setPrefill(null);
            requestAnimationFrame(() => add.current?.focus());
          }}
        />
      )}
      {open && !adding && (
        <Button
          ref={add}
          type="button"
          size="sm"
          variant="outline"
          className="self-start"
          aria-label={`Connect a source to ${displayName}`}
          onClick={() => setAdding(true)}
        >
          Connect a source
        </Button>
      )}
    </section>
  );
}

export function ConnectionsSection({ open }: { open: boolean }) {
  const id = useId();
  const { vm, failed } = useConnections(open);
  const pending = useStore(pendingConnectionStore, (s) => s.draft);
  const shapes = useMemo(() => (vm?.shapes ?? []).map((shape) => new RegExp(shape)), [vm?.shapes]);
  // A drive nobody here can connect, and that follows nothing, has nothing to say.
  const drives = vm?.drives.filter(
    ({ connections, fixed, again }) => connections.length > 0 || fixed === null || again,
  );
  if (!open || (failed === null && drives?.length === 0)) return null;
  return (
    <section
      aria-labelledby={`${id}-title`}
      className="flex min-w-0 flex-col gap-3 border-t pt-4 text-sm"
    >
      <h3 id={`${id}-title`} className="font-medium">
        {CONNECTIONS_TITLE}
      </h3>
      <p className="text-muted-foreground text-xs">{CONNECTIONS_NOTE}</p>
      {failed !== null && (
        <p role="alert" className="text-destructive text-xs [overflow-wrap:anywhere]">
          {failed}
        </p>
      )}
      {drives === undefined && failed === null && <p>{CONNECTIONS_READING}</p>}
      {drives?.map((drive) => (
        <Drive key={drive.domain} drive={drive} shapes={shapes} pending={pending} />
      ))}
    </section>
  );
}
