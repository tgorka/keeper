/**
 * Settings › Account › what the account holds beside what is here: the person's switch, and one
 * item for each setting with both values and, below them, what would become of it. What would be
 * lost on this device stands first and is marked; what stays the same is folded.
 *
 * Every word about a setting is Rust's (`keeper_settings::preview_screen`), and so is what the
 * switch does: it changes no setting. Only a press on it gives or takes back the person's yes.
 */
import { TriangleAlert } from "lucide-react";
import { type RefObject, useCallback, useEffect, useId, useRef, useState } from "react";
import { FoldToggle, useFold } from "@/components/layout/list-fold";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import {
  type AccountPreviewDriveVm,
  type AccountPreviewRowVm,
  type AccountPreviewVm,
  accountPreview,
  accountPreviewSet,
} from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";

/** The switch, for whoever leads a person here (`openSetting("account", …)`). */
export const ACCOUNT_PREVIEW_SWITCH_ID = "settings-account-preview";
export const ACCOUNT_PREVIEW_TITLE = "Show what my account holds";
export const ACCOUNT_PREVIEW_READING = "Checking…";
export const ACCOUNT_PREVIEW_CHANGES = "What is not the same";
export const ACCOUNT_PREVIEW_NO_CHANGES = "Nothing differs.";
export const ACCOUNT_PREVIEW_DRIVES = "New recordings, transcribed automatically";
export const ACCOUNT_PREVIEW_LOST = "Your choice would be lost";
export const ACCOUNT_PREVIEW_AGAIN = "Try again";
const NOT_READ = "What your account holds could not be read.";

/** While the account has not answered, or a read failed, it looks again: soon, then seldom. */
const SOON_MS = 3_000;
const SELDOM_MS = 30_000;
const SOON_TIMES = 5;

const SETTINGS = { one: "setting stays as it is", many: "settings stay as they are" };

interface Shown {
  vm: AccountPreviewVm | null;
  error: string | null;
  /** How many answers came; each of them sets the next look anew. */
  looks: number;
}

/**
 * `since` moves with each sync of the account, and what is shown is read again then.
 * `reaches`: this device knows an agents server, so an answer may come by itself.
 */
export function AccountPreview({ since, reaches }: { since: string; reaches: boolean }) {
  const [{ vm, error, looks }, setShown] = useState<Shown>({ vm: null, error: null, looks: 0 });
  const [busy, setBusy] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const note = useId();
  const phone = useShellLayout().phone;

  const read = useCallback(
    () =>
      accountPreview().then(
        (next) => setShown(({ looks }) => ({ vm: next, error: null, looks: looks + 1 })),
        (raw: unknown) => {
          logFailure("account.preview")(raw);
          // Whether the switch is on is not known now, so nothing of the account stays in sight.
          const why = syncErrorMessage(raw, NOT_READ);
          setShown(({ looks }) => ({ vm: null, error: why, looks: looks + 1 }));
        },
      ),
    [],
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `since` is why it is read again.
  useEffect(() => {
    void read();
  }, [read, since]);

  const failed = vm === null && error !== null;
  const waiting = failed || (reaches && vm !== null && vm.waits !== null);
  useLookAgain(waiting && !busy, looks, root, read);

  const again = () => {
    setBusy(true);
    void read().finally(() => setBusy(false));
  };

  const press = (on: boolean) => {
    setBusy(true);
    void accountPreviewSet(on)
      .then(
        (next) => setShown(({ looks }) => ({ vm: next, error: next.problem, looks: looks + 1 })),
        (raw: unknown) => {
          logFailure("account.previewSet")(raw);
          // What is kept may be either: it is asked again, and never guessed.
          return read();
        },
      )
      .finally(() => setBusy(false));
  };

  return (
    <div ref={root} className="flex min-w-0 flex-col gap-2">
      {vm === null && error === null && (
        <p className="text-muted-foreground">{ACCOUNT_PREVIEW_READING}</p>
      )}
      {vm !== null && (
        <>
          <div className={cn("flex items-center gap-2", phone && "min-h-11")}>
            <Switch
              id={ACCOUNT_PREVIEW_SWITCH_ID}
              className="scroll-mt-6"
              checked={vm.on}
              disabled={busy}
              aria-describedby={note}
              onCheckedChange={press}
            />
            <label
              htmlFor={ACCOUNT_PREVIEW_SWITCH_ID}
              className={cn("min-w-0 font-medium", phone && "flex min-h-11 flex-1 items-center")}
            >
              {ACCOUNT_PREVIEW_TITLE}
            </label>
          </div>
          <p id={note} className="text-muted-foreground">
            {vm.note}
          </p>
        </>
      )}
      {error !== null && (
        <p role="alert" className="text-destructive">
          {error}
        </p>
      )}
      {failed && (
        <Button
          type="button"
          size="sm"
          variant="outline"
          className={cn("self-start", phone && "min-h-11")}
          disabled={busy}
          onClick={again}
        >
          {ACCOUNT_PREVIEW_AGAIN}
        </Button>
      )}
      {vm !== null && vm.waits !== null && <p role="status">{vm.waits}</p>}
      {vm?.on && vm.waits === null && <Compared vm={vm} phone={phone} />}
      {vm !== null && vm.drives.length > 0 && <Drives drives={vm.drives} />}
    </div>
  );
}

/** Reads again while `waiting`, one answer after another, and only while a person can see it. */
function useLookAgain(
  waiting: boolean,
  looks: number,
  root: RefObject<HTMLElement | null>,
  read: () => Promise<void>,
): void {
  const soon = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each answer (`looks`) sets the next look.
  useEffect(() => {
    if (!waiting) {
      soon.current = 0;
      return;
    }
    let timer = 0;
    const later = () => {
      timer = window.setTimeout(
        () => {
          // Settings keeps a section it does not show: nobody asks for one out of sight.
          const seen = (root.current?.getClientRects().length ?? 0) > 0;
          if (document.visibilityState === "hidden" || !seen) return later();
          soon.current += 1;
          void read();
        },
        soon.current < SOON_TIMES ? SOON_MS : SELDOM_MS,
      );
    };
    later();
    return () => clearTimeout(timer);
  }, [waiting, looks, root, read]);
}

function Compared({ vm, phone }: { vm: AccountPreviewVm; phone: boolean }) {
  const changes = useFold(vm.changes, { unfoldToAll: true });
  const same = useFold(vm.same, { unfoldToAll: true, foldedTo: 0 });
  const stay = countLabel(vm.same.length, SETTINGS);
  // Under a finger the control needs more height than its words have.
  const tall = phone && "[&>button]:min-h-11";
  return (
    <>
      {vm.changes.length === 0 ? (
        <p role="status">{ACCOUNT_PREVIEW_NO_CHANGES}</p>
      ) : (
        <>
          <Settings label={ACCOUNT_PREVIEW_CHANGES} rows={changes.visible} />
          <div className={cn("flex", tall)}>
            <FoldToggle rows={vm.changes} fold={changes} label={ACCOUNT_PREVIEW_CHANGES} />
          </div>
        </>
      )}
      {vm.same.length > 0 && (
        <>
          <div className={cn("flex flex-wrap items-center gap-x-2", tall)}>
            <p className="text-muted-foreground">{stay}</p>
            <FoldToggle rows={vm.same} fold={same} label={stay} />
          </div>
          {same.visible.length > 0 && <Settings label={stay} rows={same.visible} />}
        </>
      )}
      {vm.apart !== null && <p className="text-muted-foreground">{vm.apart}</p>}
    </>
  );
}

function Settings({ label, rows }: { label: string; rows: readonly AccountPreviewRowVm[] }) {
  return (
    <ul aria-label={label} className="flex min-w-0 flex-col divide-y divide-border">
      {rows.map((row) => (
        <li key={row.id} className="flex min-w-0 flex-col gap-1 py-3">
          <p className="min-w-0 font-semibold [overflow-wrap:anywhere]">{row.name}</p>
          <Sides now={row.now} account={row.account} />
          {row.lost && (
            <p className="flex items-center gap-1.5 text-held">
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden />
              {ACCOUNT_PREVIEW_LOST}
            </p>
          )}
          <p>{row.change}</p>
        </li>
      ))}
    </ul>
  );
}

function Drives({ drives }: { drives: readonly AccountPreviewDriveVm[] }) {
  const title = useId();
  return (
    <section
      aria-labelledby={title}
      className="mt-2 flex min-w-0 flex-col border-border border-t pt-3"
    >
      <h3 id={title} className="font-medium">
        {ACCOUNT_PREVIEW_DRIVES}
      </h3>
      <ul className="flex min-w-0 flex-col divide-y divide-border">
        {drives.map((row) => (
          <li key={row.drive ?? ""} className="flex min-w-0 flex-col gap-1 py-3">
            <p className="font-semibold [overflow-wrap:anywhere]">
              {row.drive === null ? "Your drives" : `Drive: ${row.drive}`}
            </p>
            <Sides now={row.now} account={row.account} />
            <p>{row.change}</p>
          </li>
        ))}
      </ul>
    </section>
  );
}

const SIDES = { now: "Now, on this device", account: "In your account" };

/** Both values, side by side where the place is wide enough. They are data, whatever they say. */
function Sides(values: { now: string; account: string }) {
  return (
    <dl className="grid gap-x-4 gap-y-1 pane-sm:grid-cols-2">
      {(["now", "account"] as const).map((side) => (
        <div key={side} className="min-w-0">
          <dt className="text-meta text-muted-foreground">{SIDES[side]}</dt>
          <dd className="[overflow-wrap:anywhere]">
            <bdi>{values[side]}</bdi>
          </dd>
        </div>
      ))}
    </dl>
  );
}
