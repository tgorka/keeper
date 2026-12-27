/**
 * Settings › Notes › What the search leaves out (D-60): the list of each drive on this device, with
 * how many files each line leaves out.
 *
 * Every line, count and refusal is Rust's (`SearchLeftOutVm`); this adds labels and the controls.
 * `temp` stands first in every list and has none: no setting puts it in. A drive with no list of its
 * own shows the organisation's, which its first change begins with. The section renders nothing on a
 * device that holds no drive.
 */
import { X } from "lucide-react";
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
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
import {
  filesLabel,
  LEAVES_LABEL,
  type LeftOut,
  type LeftOutPort,
  useLeftOut,
} from "@/hooks/use-left-out";
import { searchLeaveOut, searchLeftOut } from "@/lib/ipc/client";
import type { SearchLeaves } from "@/lib/ipc/gen/SearchLeaves";
import type { SearchLeftOutVm } from "@/lib/ipc/gen/SearchLeftOutVm";
import { savedWhen } from "@/lib/typed-fields";

export const LEFT_OUT_TITLE = "What the search leaves out";
export const LEFT_OUT_NOTE =
  "What the search of the map and of your notes leaves out, drive by drive. It says what is found, not who may read a file, and changing it deletes none.";
export const LEFT_OUT_READING = "Counting the files…";
export const LEFT_OUT_GENERAL =
  "This drive has no list of its own, so the organisation's holds. A change here starts its own.";

const PORT: LeftOutPort = {
  read: (domain, node) => searchLeftOut(domain, node),
  change: (domain, change, node) => searchLeaveOut(domain, change, node),
};

/** What a line may leave. */
const CHOICES: readonly SearchLeaves[] = ["words", "name"];

function Leaves({
  value,
  label,
  disabled,
  onChange,
}: {
  value: SearchLeaves;
  label: string;
  disabled: boolean;
  onChange(value: SearchLeaves): void;
}) {
  return (
    <Select
      value={value}
      disabled={disabled}
      onValueChange={(next) => onChange(next as SearchLeaves)}
    >
      <SelectTrigger size="sm" aria-label={label} className="w-full pane-sm:w-72">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {CHOICES.map((choice) => (
          <SelectItem key={choice} value={choice}>
            {LEAVES_LABEL[choice]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function DriveList({ drive, left }: { drive: SearchLeftOutVm; left: LeftOut }) {
  const id = useId();
  const [line, setLine] = useState("");
  const [leaves, setLeaves] = useState<SearchLeaves>("words");
  const [size, setSize] = useState<string | null>(null);
  const field = useRef<HTMLInputElement>(null);
  const off = left.busy || drive.fixed !== null;

  const add = async (event: FormEvent) => {
    event.preventDefault();
    const named = line.trim();
    if (named === "" || off) return;
    const after = await left.change(drive.domain, { kind: "line", line: named, leaves });
    // What was refused stays in the field, to be put right.
    if (after !== null && after.said === null) setLine("");
  };
  const searchAgain = async (named: string) => {
    await left.change(drive.domain, { kind: "line", line: named, leaves: "all" });
    // The button that had the focus went with its line.
    field.current?.focus();
  };
  const saveSize = async () => {
    const maxMb = Number(size);
    if (size === null || off) return;
    if (Number.isInteger(maxMb) && maxMb >= 0 && maxMb !== drive.maxMb) {
      await left.change(drive.domain, { kind: "maxMb", maxMb });
    }
    setSize(null);
  };

  return (
    <section
      aria-labelledby={`${id}-name`}
      data-domain={drive.domain}
      className="flex min-w-0 flex-col gap-2"
    >
      <h4 id={`${id}-name`} className="font-medium">
        {drive.displayName}
      </h4>
      {drive.fixed !== null && <p className="text-muted-foreground text-xs">{drive.fixed}</p>}
      {drive.fixed === null && drive.from === "general" && (
        <p className="text-muted-foreground text-xs">{LEFT_OUT_GENERAL}</p>
      )}
      <ul aria-label={`Left out in ${drive.displayName}`} className="flex min-w-0 flex-col gap-1">
        {drive.lines.map((each) => (
          <li
            key={each.line}
            className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 rounded-md border px-2 py-1.5"
          >
            <span className="min-w-0 flex-1 basis-40 [overflow-wrap:anywhere]">
              {each.line}
              <span className="block text-muted-foreground text-xs">{filesLabel(each.files)}</span>
            </span>
            {each.leaves === "nothing" || drive.fixed !== null ? (
              <span className="text-muted-foreground text-xs">{LEAVES_LABEL[each.leaves]}</span>
            ) : (
              <span className="flex min-w-0 items-center gap-1">
                <Leaves
                  value={each.leaves}
                  label={`How ${each.line} is found`}
                  disabled={off}
                  onChange={(next) =>
                    void left.change(drive.domain, { kind: "line", line: each.line, leaves: next })
                  }
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Search ${each.line} again`}
                  disabled={off}
                  onClick={() => void searchAgain(each.line)}
                >
                  <X aria-hidden />
                </Button>
              </span>
            )}
          </li>
        ))}
      </ul>
      {drive.fixed === null && (
        <form onSubmit={add} className="flex min-w-0 flex-wrap items-end gap-2">
          <div className="flex min-w-0 flex-1 basis-40 flex-col gap-1">
            <Label htmlFor={`${id}-line`} className="text-xs">
              Folder, or a tag as tag:life/health
            </Label>
            <Input
              id={`${id}-line`}
              ref={field}
              value={line}
              placeholder="files/code"
              autoComplete="off"
              disabled={left.busy}
              onChange={(event) => setLine(event.target.value)}
            />
          </div>
          <Leaves
            value={leaves}
            label="How it is found from now on"
            disabled={left.busy}
            onChange={setLeaves}
          />
          <Button type="submit" size="sm" disabled={off || line.trim() === ""}>
            Leave out
          </Button>
        </form>
      )}
      <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs">
        <Label htmlFor={`${id}-size`} className="font-normal text-xs">
          No meaning is read of a file larger than
        </Label>
        <Input
          {...savedWhen(size === null)}
          id={`${id}-size`}
          type="number"
          min={1}
          max={1024}
          className="h-7 w-20"
          value={size ?? drive.maxMb}
          disabled={off}
          onChange={(event) => setSize(event.target.value)}
          onBlur={() => void saveSize()}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              void saveSize();
            }
          }}
        />
        <span>MB</span>
      </div>
      {drive.said !== null && (
        <p role="status" className="text-xs [overflow-wrap:anywhere]">
          {drive.said}
        </p>
      )}
    </section>
  );
}

/**
 * Whether the section was on screen since Settings opened. Every section stays mounted while another
 * category is shown, and counting the files of every drive is not for nothing.
 */
function useSeen(open: boolean) {
  const at = useRef<HTMLElement>(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    if (!open) setSeen(false);
    const section = at.current;
    if (!open || section === null) return;
    if (typeof IntersectionObserver === "undefined") {
      setSeen(true);
      return;
    }
    const observer = new IntersectionObserver((entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      setSeen(true);
      observer.disconnect();
    });
    observer.observe(section);
    return () => observer.disconnect();
  }, [open]);
  return { at, seen };
}

export function LeftOutSection({ open }: { open: boolean }) {
  const id = useId();
  const { at, seen } = useSeen(open);
  const left = useLeftOut(PORT, seen);
  if (left.failed === null && left.drives?.length === 0) return null;
  return (
    <section
      ref={at}
      aria-labelledby={`${id}-title`}
      className="flex min-w-0 flex-col gap-3 border-t pt-4 text-sm"
    >
      <h3 id={`${id}-title`} className="font-medium">
        {LEFT_OUT_TITLE}
      </h3>
      <p className="text-muted-foreground text-xs">{LEFT_OUT_NOTE}</p>
      {left.failed !== null && (
        <p role="alert" className="text-destructive text-xs [overflow-wrap:anywhere]">
          {left.failed}
        </p>
      )}
      {left.drives === null && left.failed === null && <p>{LEFT_OUT_READING}</p>}
      {left.drives?.map((drive) => (
        <DriveList key={drive.domain} drive={drive} left={left} />
      ))}
    </section>
  );
}
