/**
 * Settings › Companion › Pinned conversation (Story 2.3, CV/AD-5, C2-REQ-06..08):
 * shows the device's pinned conversation, lets the person pin one by pasting any
 * T3 thread link (local or linked environment) with a display name of their own,
 * open it directly (surfacing unpaired-link or asleep-machine refusals), or remove it.
 */
import { type FormEvent, useEffect, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { logFailure } from "@/lib/failure";
import {
  clearPinnedConversation,
  hydratePinnedCompanion,
  openPinnedConversation,
  pinConversation,
  pinConversationLink,
  usePinnedCompanion,
} from "@/lib/stores/pinned-companion";
import { syncErrorMessage } from "@/lib/stores/sync";
import { savedWhen } from "@/lib/typed-fields";

export function CompanionPinned({ busy }: { busy: boolean }) {
  const id = useId();
  const pinned = usePinnedCompanion((s) => s.pinned);
  const [label, setLabel] = useState("");
  const [link, setLink] = useState("");
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void hydratePinnedCompanion();
  }, []);

  useEffect(() => {
    setLabel(pinned?.label ?? "");
  }, [pinned?.label]);

  const disabled = busy || working;
  const trimmedLink = link.trim();
  const trimmedLabel = label.trim();
  const canRenameOnly =
    pinned !== null && trimmedLink === "" && trimmedLabel !== "" && trimmedLabel !== pinned.label;
  const canSubmit = trimmedLink !== "" || canRenameOnly;

  const onSave = (event: FormEvent) => {
    event.preventDefault();
    if (!canSubmit) return;
    setError(null);
    setWorking(true);
    const run =
      trimmedLink !== ""
        ? pinConversationLink(trimmedLink, trimmedLabel || null).then(() => {
            setLink("");
          })
        : pinned !== null
          ? pinConversation({
              label: trimmedLabel,
              threadId: pinned.threadId,
              environmentId: pinned.environmentId,
            })
          : Promise.resolve();
    void run
      .catch((raw: unknown) => {
        logFailure("companion.pinned.linkSet")(raw);
        setError(syncErrorMessage(raw, "Could not save the pinned conversation."));
      })
      .finally(() => setWorking(false));
  };

  const onOpen = () => {
    setError(null);
    setWorking(true);
    void openPinnedConversation()
      .then((refusal) => {
        if (refusal !== null) setError(refusal);
      })
      .finally(() => setWorking(false));
  };

  const onClear = () => {
    setError(null);
    setWorking(true);
    void clearPinnedConversation()
      .catch((raw: unknown) => {
        logFailure("companion.pinned.clear")(raw);
        setError(syncErrorMessage(raw, "Could not remove the pinned conversation."));
      })
      .finally(() => setWorking(false));
  };

  return (
    <div className="flex min-w-0 flex-col gap-2 border-border border-t pt-3">
      <h4 className="font-medium">Pinned conversation</h4>
      <p className="text-muted-foreground text-xs">
        Pin one conversation from a row on the map, or paste a T3 Code thread link below (local or
        on an environment your local T3 Code links). keeper always opens it through this device’s
        loopback T3 Code server.
      </p>
      {pinned === null ? (
        <p className="text-muted-foreground text-xs">No conversation is pinned yet.</p>
      ) : (
        <div
          className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-2.5 py-2"
          data-slot="pinned-companion-summary"
        >
          <div className="min-w-0 flex-1">
            <p className="truncate font-medium">{pinned.label}</p>
            <p className="truncate font-mono text-muted-foreground text-xs">
              {pinned.environmentId
                ? `${pinned.environmentId}/${pinned.threadId}`
                : pinned.threadId}
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <Button type="button" size="xs" variant="outline" disabled={disabled} onClick={onOpen}>
              Open
            </Button>
            <Button type="button" size="xs" variant="outline" disabled={disabled} onClick={onClear}>
              Remove
            </Button>
          </div>
        </div>
      )}
      <form onSubmit={onSave} className="flex flex-col gap-2">
        <div className="flex flex-col gap-1">
          <Label htmlFor={`${id}-label`}>Name</Label>
          <Input
            {...savedWhen(trimmedLabel === (pinned?.label ?? ""))}
            id={`${id}-label`}
            type="text"
            value={label}
            disabled={disabled}
            placeholder="Name shown on the button and map"
            onChange={(event) => setLabel(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor={`${id}-link`}>T3 thread link</Label>
          <Input
            id={`${id}-link`}
            type="text"
            value={link}
            disabled={disabled}
            placeholder="http://127.0.0.1:3773/<environment>/<thread> or /linked/…"
            onChange={(event) => setLink(event.target.value)}
          />
        </div>
        <div className="flex items-center gap-2">
          <Button type="submit" size="sm" variant="outline" disabled={disabled || !canSubmit}>
            {pinned === null ? "Pin conversation" : canRenameOnly ? "Save name" : "Update link"}
          </Button>
        </div>
      </form>
      {error !== null && (
        <p role="alert" className="text-destructive text-xs [overflow-wrap:anywhere]">
          {error}
        </p>
      )}
    </div>
  );
}
