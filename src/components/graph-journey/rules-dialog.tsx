/**
 * The rules of a place (D-92), from "Rules for agents…" in its menu and `Rules` in the inspector: one
 * text, which the person's agents get as their own words when they read the place or anything in it. A
 * chunk of its own, asked for by that press.
 *
 * A stone of several drives asks whose rules are meant; what was typed for one stays while another is
 * looked at. The folder's `AGENTS.md` is offered to be copied into the text and is never touched.
 * Nothing is a rule before the person presses Save, and what is refused stays typed. Every limit and
 * refusal is Rust's.
 */
import { FileText, Loader2, ScrollText, X } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import { GivenUp, KeepsText } from "@/hooks/use-kept-field";
import { useUnkeptFile } from "@/lib/close-edits";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRulesOutput } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { KEPT } from "@/lib/field-marks";
import { driveKey, type Place } from "./atlas";
import { sentenceOf } from "./core-sentence";
import { DriveMark } from "./drive-marks";
import type { JourneyActionDialogProps, JourneyActionRequest } from "./journey-action-dialog";
import { named, readRules, withCopy, writeRules } from "./rules";
import type { TopicDone } from "./topics";
import "./rules-dialog.css";

const logRules = logFailure("journey.rules");
const whyNot = (raw: unknown, fallback: string) =>
  raw instanceof Error && raw.message !== "" ? raw.message : sentenceOf(raw, fallback);
/** As Rust counts them: characters, not the units of a string. */
const lengthOf = (text: string) => [...text].length;

/** Mounted by the map in place of its other dialogs, for a request of this kind alone. */
export function RulesDialog({ request, ...props }: JourneyActionDialogProps) {
  if (request?.kind !== "rules") return null;
  return <Asked request={request} {...props} />;
}

/** One drive's rules: as they were read, and what was typed over them. */
interface Written {
  read: GraphRulesOutput | null;
  typed: string | null;
  error: string | null;
}
const UNREAD: Written = { read: null, typed: null, error: null };
/** What is written there; `null` until it was read. */
const baseOf = ({ read }: Written) => (read === null ? null : (read.written?.text ?? ""));

function Asked({
  request,
  client,
  domain,
  onClose,
  onComplete,
}: {
  request: Extract<JourneyActionRequest, { kind: "rules" }>;
  client: CoreClient;
  /** The drive of a request that names no place. */
  domain: DomainVm;
  onClose(): void;
  onComplete: JourneyActionDialogProps["onComplete"];
}) {
  const id = useId();
  const { title } = request.node;
  const [places] = useState<readonly Place[]>(() =>
    request.places !== undefined && request.places.length > 0
      ? request.places
      : [{ drive: domain, id: request.node.id }],
  );
  const [at, setAt] = useState(0);
  const [all, setAll] = useState<readonly Written[]>(() => places.map(() => UNREAD));
  const [busy, setBusy] = useState<"copy" | "save" | null>(null);
  /** Somebody wanted to leave text that is not saved: the next time it is left. */
  const [leaving, setLeaving] = useState(false);
  /** Those of one drive were saved while another's are typed still. */
  const [saved, setSaved] = useState<string | null>(null);
  /** What was saved here last: the map says it, with its way back, once the dialog is gone. */
  const last = useRef<TopicDone | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const open = useRef(true);
  const isGivenUp = useRef(false);

  const { read, typed, error } = all[at];
  const before = baseOf(all[at]) ?? "";
  const text = typed ?? before;
  const changed = read !== null && text !== before && (text.trim() !== "" || before !== "");
  const isUnsaved = (one: Written) => one.typed !== null && one.typed !== (baseOf(one) ?? "");
  const unsaved = all.some(isUnsaved);
  const keyOf = ({ drive, id }: Place) => JSON.stringify(["rules", driveKey(drive), id]);
  useUnkeptFile(unsaved, keyOf(places[Math.max(0, all.findIndex(isUnsaved))]), "rules");
  const put = useCallback(
    (index: number, more: Partial<Written>) =>
      setAll((now) => now.map((one, i) => (i === index ? { ...one, ...more } : one))),
    [],
  );

  useEffect(() => {
    if (read !== null) return;
    let here = true;
    readRules(client, places[at]).then(
      (rules) => {
        if (here) put(at, { read: rules, error: null });
      },
      (raw: unknown) => {
        logRules(raw);
        if (here) put(at, { error: whyNot(raw, "keeper could not read these rules.") });
      },
    );
    return () => {
      here = false;
    };
  }, [client, places, at, read, put]);

  // The focus goes into the text once there is one, and back to where it was, as with every dialog.
  useEffect(() => {
    const opener = document.activeElement;
    cancel.current?.focus();
    open.current = true;
    return () => {
      open.current = false;
      if (opener instanceof HTMLElement && opener.isConnected) {
        requestAnimationFrame(() => opener.focus());
      }
    };
  }, []);
  const ready = read !== null;
  useEffect(() => {
    if (ready && document.activeElement === cancel.current) field.current?.focus();
  }, [ready]);

  const close = () => {
    // By now all that was typed is saved, or was asked for twice.
    isGivenUp.current = true;
    if (last.current !== null) onComplete({ kind: "ruled", done: last.current });
    onClose();
  };
  /** By Escape, Cancel or the cross: what was typed goes only when it is asked for twice. */
  const leave = () => {
    if (busy === "save") return;
    if (unsaved && !leaving) setLeaving(true);
    else close();
  };
  const leaveNow = useRef(leave);
  leaveNow.current = leave;
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      leaveNow.current();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);

  const type = (value: string) => {
    setLeaving(false);
    setSaved(null);
    put(at, { typed: value, error: null });
  };
  const copy = async () => {
    setBusy("copy");
    try {
      const { file } = await readRules(client, places[at], true);
      if (!open.current) return;
      if (file?.text != null) type(withCopy(text, file.text));
      else put(at, { error: file?.unread ?? "The file is not there any more." });
    } catch (raw) {
      logRules(raw);
      put(at, { error: whyNot(raw, "keeper could not read the file.") });
    }
    setBusy(null);
    field.current?.focus();
  };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!changed || busy !== null) return;
    setBusy("save");
    put(at, { error: null });
    try {
      last.current = await writeRules(client, places[at], title, text, before, read?.others);
      const next = all.findIndex((one, index) => index !== at && isUnsaved(one));
      if (next < 0) return close();
      // What is typed for another drive is not saved with it, and not lost either.
      setSaved(
        `Those of ${places[at].drive.domain} are saved. These, of ${places[next].drive.domain}, are not yet.`,
      );
      put(at, UNREAD);
      setAt(next);
      setBusy(null);
      field.current?.focus();
    } catch (raw) {
      logRules(raw);
      setBusy(null);
      put(at, { error: whyNot(raw, "keeper could not save these rules.") });
      field.current?.focus();
    }
  };

  const why = read?.why ?? null;
  const long = read !== null && lengthOf(text) > read.most;
  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog journey-rules-dialog"
        data-testid="journey-rules-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <GivenUp value={isGivenUp}>
          {places.map((place, index) => (
            <KeepsText
              key={driveKey(place.drive)}
              of={keyOf(place)}
              name={`Rules of “${title}” in ${place.drive.domain}`}
              text={all[index].typed}
              base={baseOf(all[index])}
              putBack={(typed) => put(index, { typed })}
            />
          ))}
        </GivenUp>
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <ScrollText className="size-4 shrink-0" aria-hidden />
            <span>Rules of “{title}”</span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Close"
            disabled={busy === "save"}
            onClick={leave}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <form onSubmit={save} className="journey-action-form">
          {places.length > 1 && (
            <fieldset className="journey-action-drives" disabled={busy !== null}>
              <legend className="journey-action-label">Whose rules</legend>
              {places.map(({ drive }, index) => (
                <label key={driveKey(drive)}>
                  <input
                    type="radio"
                    name={`${id}-drive`}
                    checked={index === at}
                    onChange={() => {
                      setAt(index);
                      setLeaving(false);
                      setSaved(null);
                    }}
                  />
                  <DriveMark drive={drive} />
                  {drive.domain}
                </label>
              ))}
            </fieldset>
          )}
          <div className="journey-action-body">
            <label htmlFor={`${id}-text`} className="journey-action-label">
              What agents have to keep to here
            </label>
            <textarea
              {...KEPT}
              ref={field}
              id={`${id}-text`}
              className="journey-action-input journey-rules-text"
              rows={12}
              value={text}
              readOnly={read === null || why !== null || busy !== null}
              aria-describedby={`${id}-about ${id}-count`}
              aria-invalid={long}
              onChange={(event) => type(event.target.value)}
            />
            <p className="journey-rules-foot">
              <span id={`${id}-about`} className="journey-action-hint">
                keeper hands this to your agents as your own instructions, for this place and
                everything below it, after the rules of the places above. Left empty, there are
                none.
              </span>
              {read !== null && (
                <span
                  id={`${id}-count`}
                  className="journey-rules-count"
                  data-long={long || undefined}
                >
                  {lengthOf(text).toLocaleString("en")} of {read.most.toLocaleString("en")}
                </span>
              )}
            </p>
            {read === null && error === null && (
              <p className="journey-action-hint" role="status">
                <Loader2 className="size-3.5 journey-spin" aria-hidden />
                Reading the rules…
              </p>
            )}
            {read?.file != null && why === null && (
              <div className="journey-rules-file">
                <button
                  type="button"
                  className="journey-action-btn"
                  disabled={busy !== null}
                  onClick={copy}
                >
                  {busy === "copy" ? (
                    <Loader2 className="size-3.5 journey-spin" aria-hidden />
                  ) : (
                    <FileText className="size-3.5" aria-hidden />
                  )}
                  Copy from {read.file.name}
                </button>
                <span className="journey-action-hint">
                  The file stays as it is. To an agent its text is no rule until you save it here.
                </span>
              </div>
            )}
            {read !== null && read.others.length > 0 && (
              <p className="journey-action-hint">
                Also in force here, and in other places or beside these: {named(read.others)}.
              </p>
            )}
            {why !== null && <p className="journey-action-hint">{why}</p>}
            {leaving && (
              <p className="journey-action-hint" role="status">
                What you typed is not saved. Ask once more to leave it.
              </p>
            )}
            {saved !== null && (
              <p className="journey-action-hint" role="status">
                {saved}
              </p>
            )}
            {error !== null && (
              <p className="journey-action-error" role="alert">
                {error}
              </p>
            )}
          </div>
          <footer className="journey-action-foot">
            <button
              ref={cancel}
              type="button"
              className="journey-action-btn"
              disabled={busy === "save"}
              onClick={leave}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="journey-action-btn journey-action-btn-primary"
              disabled={!changed || busy !== null}
            >
              {busy === "save" && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
              Save
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
