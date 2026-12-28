/** The room's name or topic, and a field to change it in where the room lets the person. */
import { Pencil } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { IconHint } from "@/components/ui/tooltip";
import { useKeptField } from "@/hooks/use-kept-field";
import { plain } from "@/lib/people/people";
import { syncErrorMessage } from "@/lib/stores/sync";

export function InlineEdit({
  room,
  label,
  value,
  empty,
  required = false,
  save,
}: {
  /** The room it is of. */
  room: { accountId: string; roomId: string };
  label: string;
  value: string | null;
  /** What stands there while there is no value. */
  empty: string;
  /** An empty value is not saved. */
  required?: boolean;
  /** Change it for everyone, or reject with the sentence; `null` where it may not be changed. */
  save: ((value: string) => Promise<void>) | null;
}) {
  const id = useId();
  const [draft, setDraft] = useState<string | null>(null);
  /** What stood there as the field was opened: somebody else may change it under it, and that is not typed. */
  const [seed, setSeed] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const change = useRef<HTMLButtonElement>(null);
  const editing = draft !== null && save !== null;
  const text = draft?.trim() ?? "";
  const kept = useKeptField(
    {
      of: JSON.stringify([room.accountId, room.roomId, label]),
      account: room.accountId,
      name: value ? `${label} of a room, now “${value}”` : `${label} of a room`,
      text: editing ? draft : null,
      base: editing ? seed : (value ?? ""),
    },
    (text) => {
      setSeed(value ?? "");
      setDraft(text);
    },
  );

  // The focus goes back to the button the field came from.
  const was = useRef(false);
  useEffect(() => {
    if (was.current && !editing) change.current?.focus();
    was.current = editing;
  }, [editing]);

  const close = () => {
    setDraft(null);
    setError(null);
  };
  // The details may float in a sheet that Escape closes, and it listens on the document before
  // anything in it does: the window comes before both.
  const form = useRef<HTMLFormElement>(null);
  useEffect(() => {
    if (!editing) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !form.current?.contains(event.target as Node)) return;
      event.preventDefault();
      event.stopPropagation();
      if (saving) return;
      setDraft(null);
      setError(null);
    };
    window.addEventListener("keydown", onKeyDown, { capture: true });
    return () => window.removeEventListener("keydown", onKeyDown, { capture: true });
  }, [editing, saving]);
  /** Set at once, where the state is a render late: a second press in the same tick does nothing. */
  const acting = useRef(false);
  const submit = async () => {
    if (save === null || acting.current || (required && text === "")) return;
    if (draft === seed || text === (value ?? "")) {
      close();
      return;
    }
    acting.current = true;
    setSaving(true);
    setError(null);
    try {
      await save(text);
      kept.settle();
      close();
    } catch (raw) {
      setError(plain(syncErrorMessage(raw, `The ${label.toLowerCase()} was not changed.`)));
    } finally {
      acting.current = false;
      setSaving(false);
    }
  };

  const changeName = `Change the ${label.toLowerCase()}`;
  if (!editing) {
    return (
      <div className="flex min-w-0 items-start gap-1">
        <div className="min-w-0 flex-1">
          <p className="text-muted-foreground text-xs">{label}</p>
          <p
            className={
              value ? "whitespace-pre-wrap break-words text-sm" : "text-muted-foreground text-sm"
            }
          >
            <bdi>{value ? plain(value) : empty}</bdi>
          </p>
        </div>
        {save !== null && (
          <IconHint label={changeName}>
            <Button
              ref={change}
              type="button"
              variant="ghost"
              size="icon"
              className="shrink-0"
              aria-label={changeName}
              onClick={() => {
                setSeed(value ?? "");
                setDraft(value ?? "");
              }}
            >
              <Pencil aria-hidden="true" />
            </Button>
          </IconHint>
        )}
      </div>
    );
  }
  return (
    <form
      ref={form}
      className="flex flex-col gap-1.5"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
    >
      <label htmlFor={`${id}-field`} className="text-muted-foreground text-xs">
        {label}, for everyone in the room
      </label>
      <Input
        {...kept.field}
        id={`${id}-field`}
        autoFocus
        value={draft}
        readOnly={saving}
        aria-invalid={error !== null}
        aria-describedby={error === null ? undefined : `${id}-error`}
        onChange={(event) => setDraft(event.target.value)}
      />
      {error !== null && (
        <p id={`${id}-error`} role="alert" className="break-words text-destructive text-xs">
          {error}
        </p>
      )}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={close}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={required && text === ""} aria-disabled={saving}>
          {saving ? "Saving…" : "Save"}
        </Button>
      </div>
    </form>
  );
}
