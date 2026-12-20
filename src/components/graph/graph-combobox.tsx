/**
 * The graph's one autocomplete: a text field whose suggestions come from the
 * domain's replica through Rust (`graph_suggest`), for nodes, tags, relations
 * and property keys. Rust ranks them, reads the typed text, and says whether
 * the text may be used as it is ("Create …") and what it becomes (a tag's
 * canonical text) or why it cannot.
 *
 * A listbox under an input rather than a popover: it sits inside panels that
 * are themselves scrolled, and it must stay keyboard-complete — arrows move,
 * Enter picks, Escape closes.
 */
import { useEffect, useId, useRef, useState } from "react";
import { Input } from "@/components/ui/input";
import { logFailure } from "@/lib/failure";
import { graphSuggest } from "@/lib/ipc/client";
import type { GraphNodeRefVm } from "@/lib/ipc/gen/GraphNodeRefVm";
import type { GraphSuggestField } from "@/lib/ipc/gen/GraphSuggestField";
import type { GraphSuggestionsVm } from "@/lib/ipc/gen/GraphSuggestionsVm";
import { cn } from "@/lib/utils";

/** What a person picked: an existing value, or the typed text as a new one. */
export type GraphPick =
  | { kind: "node"; node: GraphNodeRefVm }
  | { kind: "value"; value: string }
  | { kind: "create"; text: string };

interface Option {
  key: string;
  label: string;
  hint?: string;
  pick: GraphPick;
}

/** How long typing settles before Rust is asked. */
export const SUGGEST_DELAY_MS = 120;

function optionsOf(
  field: GraphSuggestField,
  vm: GraphSuggestionsVm,
  typed: string,
  createLabel: string,
): Option[] {
  const out: Option[] = [];
  if (field === "nodes") {
    for (const node of vm.nodes) {
      out.push({
        key: node.id,
        label: node.title,
        hint: node.pending ? `${node.kind} · waiting to sync` : node.kind,
        pick: { kind: "node", node },
      });
    }
  } else if (field === "tags") {
    for (const tag of vm.tags) {
      out.push({
        key: tag.text,
        label: tag.text,
        hint: tag.uses === 1 ? "1 node" : `${tag.uses} nodes`,
        pick: { kind: "value", value: tag.text },
      });
    }
  } else {
    const values = field === "relations" ? vm.relations : vm.propertyKeys;
    for (const value of values)
      out.push({ key: value, label: value, pick: { kind: "value", value } });
  }
  if (vm.canCreate && typed.trim() !== "") {
    const shown = field === "tags" && vm.preview ? vm.preview : typed.trim();
    out.push({
      key: `create:${shown}`,
      label: `${createLabel} “${shown}”`,
      pick: { kind: "create", text: typed.trim() },
    });
  }
  return out;
}

export interface GraphComboboxProps {
  domain: string;
  field: GraphSuggestField;
  /** Accessible name of the field. */
  label: string;
  placeholder?: string;
  /** For nodes: only these kinds; for property keys: the node's kind first. */
  kinds?: string[];
  /** The word before a new value ("Create", "Add"). */
  createLabel?: string;
  /** Keep the typed text after a pick (a relation field shows what it holds). */
  keepText?: boolean;
  /** The text, when the parent owns it. */
  value?: string;
  onTextChange?: (text: string) => void;
  onPick: (pick: GraphPick) => void;
  disabled?: boolean;
  autoFocus?: boolean;
  className?: string;
}

export function GraphCombobox({
  domain,
  field,
  label,
  placeholder,
  kinds,
  createLabel = "Create",
  keepText = false,
  value,
  onTextChange,
  onPick,
  disabled = false,
  autoFocus = false,
  className,
}: GraphComboboxProps) {
  const [own, setOwn] = useState("");
  const text = value ?? own;
  const setText = (next: string) => {
    if (value === undefined) setOwn(next);
    onTextChange?.(next);
  };
  const [vm, setVm] = useState<GraphSuggestionsVm | null>(null);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const listId = useId();
  const asked = useRef(0);
  const kindsKey = (kinds ?? []).join("\n");

  useEffect(() => {
    if (!open) return;
    const ticket = ++asked.current;
    const timer = window.setTimeout(() => {
      graphSuggest(domain, field, text, kindsKey === "" ? [] : kindsKey.split("\n"))
        .then((answer) => {
          if (ticket === asked.current) {
            setVm(answer);
            setActive(0);
          }
        })
        .catch(logFailure("graph.suggest"));
    }, SUGGEST_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [domain, field, text, kindsKey, open]);

  const options = vm ? optionsOf(field, vm, text, createLabel) : [];
  const why = vm && !vm.canCreate && field !== "nodes" && text.trim() !== "" ? vm.preview : null;
  const choose = (option: Option) => {
    onPick(option.pick);
    setOpen(false);
    if (!keepText) setText("");
    else if (option.pick.kind === "value") setText(option.pick.value);
  };

  return (
    <div className={cn("relative min-w-0", className)}>
      <Input
        role="combobox"
        aria-label={label}
        aria-expanded={open && options.length > 0}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={open && options[active] ? `${listId}-${active}` : undefined}
        placeholder={placeholder}
        value={text}
        disabled={disabled}
        autoFocus={autoFocus}
        onChange={(event) => {
          setText(event.target.value);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => window.setTimeout(() => setOpen(false), 120)}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown") {
            event.preventDefault();
            setOpen(true);
            setActive((i) => Math.min(i + 1, Math.max(options.length - 1, 0)));
          } else if (event.key === "ArrowUp") {
            event.preventDefault();
            setActive((i) => Math.max(i - 1, 0));
          } else if (event.key === "Enter") {
            const option = options[active];
            if (open && option) {
              event.preventDefault();
              choose(option);
            }
          } else if (event.key === "Escape") {
            setOpen(false);
          }
        }}
      />
      {open && options.length > 0 ? (
        <div
          id={listId}
          role="listbox"
          tabIndex={-1}
          aria-label={label}
          className="absolute top-full right-0 left-0 z-20 mt-1 max-h-64 overflow-auto rounded-md border bg-popover py-1 shadow-md"
        >
          {options.map((option, index) => (
            <div
              key={option.key}
              id={`${listId}-${index}`}
              role="option"
              tabIndex={-1}
              aria-selected={index === active}
              className={cn(
                "flex cursor-pointer items-baseline justify-between gap-3 px-2 py-1 text-sm",
                index === active && "bg-accent text-accent-foreground",
              )}
              onMouseDown={(event) => {
                event.preventDefault();
                choose(option);
              }}
              onMouseEnter={() => setActive(index)}
            >
              <span className="min-w-0 truncate">{option.label}</span>
              {option.hint ? (
                <span className="shrink-0 text-meta text-muted-foreground">{option.hint}</span>
              ) : null}
            </div>
          ))}
        </div>
      ) : null}
      {open && why ? <p className="mt-1 text-meta text-muted-foreground">{why}</p> : null}
    </div>
  );
}
