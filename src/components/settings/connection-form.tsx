/**
 * The form of one connection (D-88): the whole of its document, for every kind of source the contract
 * names. Rust judges it (`keeper_settings::connections::change`) and says which key is at fault; what is
 * judged here first is only what must not leave the window. A text that looks like a token is not even
 * taken into the field, and where a secret is kept is taken as an `op://` reference alone.
 */
import {
  type FormEvent,
  type HTMLAttributes,
  type ReactNode,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { EVERY_WORDS, PROVIDER_NAME } from "@/lib/connections";
import { SECRET } from "@/lib/field-marks";
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionRefusedVm } from "@/lib/ipc/gen/ConnectionRefusedVm";
import { googlePickerNotice } from "@/lib/sources/google-follow";
import type { PendingConnectionDraft } from "@/lib/stores/pending-connection";

export const TOKEN_REFUSED =
  "This looks like a token, so keeper did not take it. No secret goes into a connection, only where it is kept, as op://vault/item.";
export const REFERENCE_ONLY =
  "Only a reference is taken, as op://vault/item, never the secret itself.";

type Provider = ConnectionDocumentVm["provider"];

/** What is typed, before it is a document. */
interface Draft {
  name: string;
  provider: Provider;
  account: string;
  secret: string;
  /** One thing a line. */
  include: string;
  branch: string;
  direction: ConnectionDocumentVm["direction"];
  every: ConnectionDocumentVm["every"];
  runner: string;
  target: string;
  keep_days: string;
  trusted: boolean;
}

/** The fields a person types a text in: the ones a token could be pasted into. */
type Typed = "name" | "account" | "secret" | "include" | "branch" | "runner" | "target";

const EMPTY: Draft = {
  name: "",
  provider: "github",
  account: "",
  secret: "",
  include: "",
  branch: "default",
  direction: "in",
  every: "1d",
  runner: "",
  target: "",
  keep_days: "",
  trusted: false,
};

const draftOf = (name: string, document: ConnectionDocumentVm): Draft => ({
  name,
  provider: document.provider,
  account: document.account,
  secret: document.secret ?? "",
  include: document.include.join("\n"),
  branch: document.branch ?? "default",
  direction: document.direction,
  every: document.every,
  runner: document.runner,
  target: document.target,
  keep_days: document.keepDays === null ? "" : String(document.keepDays),
  trusted: document.trusted,
});

/** The document a draft stands for: what another kind of source has no word for is left out. */
export function documentOf(draft: Draft): ConnectionDocumentVm {
  const { provider } = draft;
  const word = (text: string) => (text.trim() === "" ? null : text.trim());
  const days = draft.keep_days.trim();
  return {
    provider,
    account: draft.account.trim(),
    secret: provider === "github" ? null : word(draft.secret),
    include:
      provider === "omi"
        ? ["*"]
        : draft.include
            .split("\n")
            .map((line) => line.trim())
            .filter((line) => line !== ""),
    branch: provider === "github" ? (word(draft.branch) ?? "default") : null,
    direction: provider === "google" ? draft.direction : "in",
    every: draft.every,
    runner: draft.runner.trim(),
    target: draft.target.trim().replace(/\/+$/, ""),
    keepDays: days === "" ? null : Number(days),
    trusted: draft.trusted,
  };
}

const TYPED: readonly Typed[] = [
  "name",
  "account",
  "secret",
  "include",
  "branch",
  "runner",
  "target",
];

/** As the contract has it: a vault and an item, and nothing after them. */
const isReference = (text: string) => /^op:\/\/[\w.\- ]+\/[\w.\- ]+$/.test(text.trim());

/** Why `draft` may not leave the window, or `null`: a token, or a secret in place of where it is kept. */
export function keptBack(draft: Draft, shapes: readonly RegExp[]): ConnectionRefusedVm | null {
  const token = TYPED.find((key) => shapes.some((shape) => shape.test(draft[key])));
  if (token !== undefined) return { key: token, sentence: TOKEN_REFUSED };
  const { provider, secret, keep_days: days } = draft;
  if (provider !== "github" && secret.trim() !== "" && !isReference(secret)) {
    return { key: "secret", sentence: REFERENCE_ONLY };
  }
  // Rust reads a whole number here, and nothing else reaches it.
  if (!/^\d{0,4}$/.test(days.trim())) {
    return { key: "keep_days", sentence: "It must be a whole number, 0 to 3650." };
  }
  return null;
}

const INCLUDE: Record<
  Exclude<Provider, "omi">,
  { label: string; hint: string; placeholder: string }
> = {
  github: {
    label: "Repositories, one a line",
    hint: "owner/* for all of an owner's, or owner/repository. A branch goes after an @.",
    placeholder: "owner/*",
  },
  google: {
    label: "What to bring, one a line",
    hint: "folder:<id>, file:<id>, calendar:<id>, or contacts.",
    placeholder: "contacts",
  },
};

const KEEP_HINT: Record<Provider, string> = {
  github: "In days. 0 keeps every one; empty is 7, since GitHub has the history.",
  google: "In days. 0 keeps every one; empty is the drive's own rule.",
  omi: "In days. 0 keeps every one; empty is the drive's own rule.",
};

export interface ConnectionFormProps {
  /** The connection that is changed, or `null` for a new one. */
  of: { name: string; document: ConnectionDocumentVm } | null;
  /** Optional Google address prefill when led from the inbox with no Google connection yet. */
  initial?: PendingConnectionDraft;
  shapes: readonly RegExp[];
  /** Why the change was not made; `null` where it was. */
  send(change: ConnectionChange): Promise<ConnectionRefusedVm | null>;
  onClose(): void;
}

export function ConnectionForm({ of, initial, shapes, send, onClose }: ConnectionFormProps) {
  const id = useId();
  // What it began with: an answer that comes later does not change what is being typed.
  const [began] = useState(of);
  const [kept] = useState(initial ?? null);
  const [draft, setDraft] = useState<Draft>(() =>
    began !== null
      ? draftOf(began.name, began.document)
      : kept !== null
        ? { ...EMPTY, provider: kept.provider, include: kept.include }
        : EMPTY,
  );
  const [refused, setRefused] = useState<ConnectionRefusedVm | null>(null);
  const [busy, setBusy] = useState(false);
  const form = useRef<HTMLFormElement>(null);
  const { provider } = draft;

  useEffect(() => {
    form.current?.querySelector<HTMLElement>("input")?.focus();
  }, []);
  // Settings can be a dialog, which hears Escape on the document before the form does and closes with all
  // that was typed. The key is the form's own while it is aimed at it, and is claimed first.
  useEffect(() => {
    const claim = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape" && form.current?.contains(event.target as Node)) {
        event.preventDefault();
      }
    };
    window.addEventListener("keydown", claim, true);
    return () => window.removeEventListener("keydown", claim, true);
  }, []);
  const at = refused?.key ?? null;
  useEffect(() => {
    if (at !== null) form.current?.querySelector<HTMLElement>(`[data-key="${at}"]`)?.focus();
  }, [at]);

  const put = <K extends keyof Draft>(key: K, value: Draft[K]) => {
    if (typeof value === "string" && shapes.some((shape) => shape.test(value))) {
      // It is not put in the field: nothing on the screen or in the window holds it.
      setRefused({ key, sentence: TOKEN_REFUSED });
      return;
    }
    setRefused((last) => (last?.key === key || last?.key === null ? null : last));
    setDraft((all) => ({ ...all, [key]: value }));
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    const back = keptBack(draft, shapes);
    if (back !== null) {
      setRefused(back);
      return;
    }
    const document = documentOf(draft);
    setBusy(true);
    setRefused(null);
    const why = await send(
      began === null
        ? { kind: "add", name: draft.name.trim(), document }
        : { kind: "replace", name: began.name, was: began.document, document },
    );
    setBusy(false);
    if (why === null) onClose();
    else setRefused(why);
  };

  const field = (
    key: keyof Draft,
    label: string,
    hint: string | null,
    control: (given: HTMLAttributes<HTMLElement> & { id: string }) => ReactNode,
  ) => {
    const own = `${id}-${key}`;
    const wrong = at === key;
    return (
      <div className="flex min-w-0 flex-col gap-1">
        <Label htmlFor={own} className="text-xs">
          {label}
        </Label>
        {control({
          id: own,
          "data-key": key,
          "aria-invalid": wrong || undefined,
          "aria-describedby": hint !== null || wrong ? `${own}-says` : undefined,
        } as HTMLAttributes<HTMLElement> & { id: string })}
        {(wrong || hint !== null) && (
          <p
            id={`${own}-says`}
            role={wrong ? "alert" : undefined}
            className={
              wrong
                ? "text-destructive text-xs [overflow-wrap:anywhere]"
                : "text-muted-foreground text-xs"
            }
          >
            {wrong ? refused?.sentence : hint}
          </p>
        )}
      </div>
    );
  };
  const text = (key: Typed | "keep_days", label: string, hint: string | null, example = "") =>
    field(key, label, hint, (given) => (
      <Input
        // A reference is wanted there, and people paste the secret itself.
        {...(key === "secret" && SECRET)}
        {...given}
        value={draft[key]}
        placeholder={example}
        autoComplete="off"
        inputMode={key === "keep_days" ? "numeric" : undefined}
        disabled={busy}
        onChange={(event) => put(key, event.target.value)}
      />
    ));
  const choice = <K extends "provider" | "every" | "direction">(
    key: K,
    label: string,
    hint: string | null,
    options: Readonly<Record<Draft[K], string>>,
  ) =>
    field(key, label, hint, (given) => (
      <Select
        value={draft[key]}
        disabled={busy}
        onValueChange={(next) => put(key, next as Draft[K])}
      >
        <SelectTrigger {...given} size="sm" className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {(Object.entries(options) as [Draft[K], string][]).map(([value, words]) => (
            <SelectItem key={value} value={value}>
              {words}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    ));

  return (
    <form
      ref={form}
      onSubmit={save}
      noValidate
      aria-label={began === null ? "New connection" : `Change ${began.name}`}
      className="flex min-w-0 flex-col gap-3 rounded-md border p-3"
      onKeyDown={(event) => {
        // A list that is open over the form takes the key for itself, though React hands it on.
        if (event.key !== "Escape" || !event.currentTarget.contains(event.target as Node)) return;
        event.stopPropagation();
        if (!busy) onClose();
      }}
    >
      {kept !== null && began === null && (
        <p className="text-muted-foreground text-xs [overflow-wrap:anywhere]">
          From inbox: {kept.address}
        </p>
      )}
      <div className="grid min-w-0 gap-3 pane-sm:grid-cols-2">
        {began === null &&
          text("name", "Name", "A short lowercase word, as code or ada-docs.", "code")}
        {choice("provider", "Source", null, PROVIDER_NAME)}
        {text("account", "Account", "What you call it. Only a label.", "ada")}
        {provider !== "github" &&
          text(
            "secret",
            "Where its secret is kept",
            "A reference to 1Password, never the secret. Empty where the runner has its own sign-in.",
            "op://vault/item",
          )}
      </div>
      {provider === "omi" ? (
        <p className="text-muted-foreground text-xs">Everything of the account is brought.</p>
      ) : (
        <>
          {field("include", INCLUDE[provider].label, INCLUDE[provider].hint, (given) => (
            <Textarea
              {...given}
              value={draft.include}
              placeholder={INCLUDE[provider].placeholder}
              disabled={busy}
              onChange={(event) => put("include", event.target.value)}
            />
          ))}
          {provider === "google" && googleIncludeNotice(draft, began?.name ?? null)}
        </>
      )}
      <div className="grid min-w-0 gap-3 pane-sm:grid-cols-2">
        {provider === "github" &&
          text("branch", "Branch", "default is each repository's own main branch.", "default")}
        {provider === "google" &&
          choice("direction", "Direction", "Both ways also sends what is changed here.", {
            in: "Only into the drive",
            both: "Both ways",
          })}
        {choice("every", "How often", null, EVERY_CHOICE)}
        {text("runner", "Runner", "The name of the one machine that does it.", "runner-1")}
        {text(
          "target",
          "Folder of the drive",
          "It must be there already. The runner writes below it.",
          "files/code",
        )}
        {text("keep_days", "How long a replaced version stays", KEEP_HINT[provider])}
      </div>
      <div className="flex min-w-0 items-center gap-2">
        <Switch
          id={`${id}-trusted`}
          checked={draft.trusted}
          disabled={busy}
          onCheckedChange={(on) => put("trusted", on)}
        />
        <Label htmlFor={`${id}-trusted`} className="font-normal text-xs">
          Agents may take what it brings as the drive's own words
        </Label>
      </div>
      {refused !== null && !isShown(refused.key, draft, began === null) && (
        <p role="alert" className="text-destructive text-xs [overflow-wrap:anywhere]">
          {refused.sentence}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" size="sm" disabled={busy}>
          {busy ? "Saving…" : began === null ? "Connect" : "Save"}
        </Button>
        <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={onClose}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

const upper = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
const EVERY_CHOICE = Object.fromEntries(
  Object.entries(EVERY_WORDS).map(([every, words]) => [every, upper(words)]),
) as Record<ConnectionDocumentVm["every"], string>;

/** Plain C4-REQ-08 picker reminder when a Google connection lists any `file:` or `folder:`. */
function googleIncludeNotice(draft: Draft, existingName: string | null): ReactNode {
  const lines = draft.include
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "");
  const hasFolder = lines.some((line) => line.startsWith("folder:"));
  const hasFile = lines.some((line) => line.startsWith("file:"));
  if (!hasFolder && !hasFile) return null;
  const kind = hasFolder ? "folder" : "file";
  const name = existingName ?? draft.name.trim();
  const runner = draft.runner.trim();
  const secret = draft.secret.trim();
  const note =
    name !== "" && runner !== ""
      ? googlePickerNotice(kind, {
          name,
          document: { runner, secret: secret === "" ? null : secret },
        })
      : googlePickerNotice(kind);
  return <p className="text-muted-foreground text-xs">{note}</p>;
}

/** Whether the field of `key` is in the form now, to say itself what is wrong with it. */
function isShown(key: string | null, { provider }: Draft, isNew: boolean): boolean {
  switch (key) {
    case "name":
      return isNew;
    case "secret":
      return provider !== "github";
    case "include":
      return provider !== "omi";
    case "branch":
      return provider === "github";
    case "direction":
      return provider === "google";
    case "provider":
    case "account":
    case "every":
    case "runner":
    case "target":
    case "keep_days":
      return true;
    default:
      return false;
  }
}
