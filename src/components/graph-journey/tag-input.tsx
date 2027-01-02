/**
 * The `#tag` filter combobox shared by the current stone (`filters.tsx`) and the sky search bar
 * (`search-where.tsx`). Kept in its own module inside the `face-filter`
 * pressed chunk so opening the river loads zero autocomplete bytes until a filter or search bar
 * unfolds (`check:journey-chunks`).
 */
import {
  type CSSProperties,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/utils";
import type { TagOption } from "./atlas";

const POPOVER_GAP = 4;
const POPOVER_MAX_H = 220;
const POPOVER_MIN_W = 180;
const POPOVER_MAX_W = 280;
const POPOVER_MARGIN = 8;

/** Filter `tags` by `query` (prefix matches before substring matches), hiding already-used entries. */
export function filterTagOptions(
  tags: readonly TagOption[],
  raw: string,
  selectedTags: readonly string[],
  excludedTags: readonly string[],
): { options: TagOption[]; negating: boolean; query: string } {
  const trimmed = raw.trim();
  const negating = /^[-!−]/.test(trimmed);
  const query = (negating ? trimmed.slice(1) : trimmed)
    .trim()
    .replace(/^#+/, "")
    .trim()
    .toLowerCase();
  const used = new Set(
    negating ? excludedTags : query === "" ? [...selectedTags, ...excludedTags] : selectedTags,
  );
  const available = tags.filter(({ text }) => !used.has(text));
  if (query === "") return { options: available, negating, query };
  const prefix: TagOption[] = [];
  const sub: TagOption[] = [];
  for (const tag of available) {
    const lower = tag.text.toLowerCase();
    if (lower.startsWith(query)) prefix.push(tag);
    else if (lower.includes(query)) sub.push(tag);
  }
  return { options: [...prefix, ...sub], negating, query };
}

/**
 * A `#tag` filter combobox: opens a portal popover with all available tags from active drives on
 * focus/click, filters live while typing (ignoring leading `#`, `-`, `!`), supports keyboard
 * navigation without stealing focus, and supports `-tag` / `!tag` negation.
 */
export function TagInput({
  label,
  placeholder,
  selectedTags,
  excludedTags,
  loadTags,
  onAdd,
  surface = "stone",
  active = true,
}: {
  label: string;
  placeholder: string;
  selectedTags: readonly string[];
  excludedTags: readonly string[];
  loadTags?: () => Promise<readonly TagOption[]>;
  onAdd(value: string, exclude?: boolean): boolean;
  surface?: "stone" | "search";
  active?: boolean;
}) {
  const [value, setValue] = useState("");
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const [loaded, setLoaded] = useState<{
    status: "idle" | "loading" | "ready";
    items: readonly TagOption[];
  }>({
    status: "idle",
    items: [],
  });
  const [style, setStyle] = useState<CSSProperties | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const reqId = useRef(0);
  const listId = useId();

  const { options, negating, query } = useMemo(
    () => filterTagOptions(loaded.items, value, selectedTags, excludedTags),
    [loaded.items, value, selectedTags, excludedTags],
  );

  // Clamp activeIndex if the filtered list shrank.
  const boundedIndex = activeIndex >= options.length ? -1 : activeIndex;

  const fetchTags = useCallback(() => {
    if (loadTags === undefined) return;
    const id = ++reqId.current;
    setLoaded((prev) => ({ status: "loading", items: prev.items }));
    void loadTags().then(
      (items) => {
        if (reqId.current === id) setLoaded({ status: "ready", items });
      },
      () => {
        if (reqId.current === id) setLoaded((prev) => ({ status: "ready", items: prev.items }));
      },
    );
  }, [loadTags]);

  const measure = useCallback(() => {
    const el = inputRef.current;
    if (el === null || typeof window === "undefined") return;
    const rect = el.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const width = Math.min(POPOVER_MAX_W, Math.max(POPOVER_MIN_W, rect.width));
    const left = Math.max(POPOVER_MARGIN, Math.min(rect.left, vw - width - POPOVER_MARGIN));
    const spaceBelow = vh - rect.bottom - POPOVER_MARGIN;
    const spaceAbove = rect.top - POPOVER_MARGIN;
    const flip = spaceBelow < 140 && spaceAbove > spaceBelow;
    const maxHeight = Math.max(
      96,
      Math.min(POPOVER_MAX_H, (flip ? spaceAbove : spaceBelow) - POPOVER_GAP),
    );
    const next: CSSProperties = flip
      ? {
          position: "fixed",
          left: `${left}px`,
          bottom: `${vh - rect.top + POPOVER_GAP}px`,
          width: `${width}px`,
          maxHeight: `${maxHeight}px`,
        }
      : {
          position: "fixed",
          left: `${left}px`,
          top: `${rect.bottom + POPOVER_GAP}px`,
          width: `${width}px`,
          maxHeight: `${maxHeight}px`,
        };
    setStyle((prev) =>
      prev !== null &&
      prev.left === next.left &&
      prev.top === next.top &&
      prev.bottom === next.bottom &&
      prev.width === next.width &&
      prev.maxHeight === next.maxHeight
        ? prev
        : next,
    );
  }, []);

  const effectiveOpen = active && open;

  useEffect(() => {
    if (!active) {
      reqId.current += 1;
      setOpen(false);
      setActiveIndex(-1);
      setValue("");
    }
  }, [active]);

  useEffect(() => {
    if (effectiveOpen) fetchTags();
  }, [effectiveOpen, fetchTags]);

  const layoutSig = `${value.length}:${selectedTags.length}:${excludedTags.length}`;
  const lastLayout = useRef("");
  useLayoutEffect(() => {
    if (!effectiveOpen) return;
    lastLayout.current = layoutSig;
    measure();
    const update = () => measure();
    const onScroll = (event: Event) => {
      // Scrolling inside the popover itself or an unrelated sibling pane cannot move the input.
      if (
        event.target instanceof Element &&
        inputRef.current !== null &&
        !event.target.contains(inputRef.current)
      ) {
        return;
      }
      measure();
    };
    window.addEventListener("resize", update);
    window.addEventListener("scroll", onScroll, { capture: true, passive: true });
    const el = inputRef.current;
    const ro =
      typeof ResizeObserver === "undefined" || el === null
        ? null
        : new ResizeObserver(() => measure());
    if (ro !== null && el !== null) {
      ro.observe(el);
      if (el.parentElement !== null) ro.observe(el.parentElement);
    }
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", onScroll, { capture: true });
      ro?.disconnect();
    };
  }, [effectiveOpen, measure, layoutSig]);

  useEffect(() => {
    if (!effectiveOpen || boundedIndex < 0) return;
    const option = listRef.current?.querySelector<HTMLElement>(
      `[data-tag-index="${boundedIndex}"]`,
    );
    option?.scrollIntoView?.({ block: "nearest" });
  }, [effectiveOpen, boundedIndex]);

  const openPopover = () => {
    if (!active) return;
    if (!open) {
      setOpen(true);
      setActiveIndex(-1);
    } else {
      fetchTags();
    }
  };

  const pickOption = (tag: string) => {
    const taken = onAdd(tag, negating);
    if (taken) {
      setValue("");
      setActiveIndex(-1);
      setOpen(false);
    }
  };

  const hasPopover =
    effectiveOpen &&
    loadTags !== undefined &&
    (options.length > 0 || loaded.status === "loading" || loaded.items.length > 0);

  const activeId = hasPopover && boundedIndex >= 0 ? `${listId}-opt-${boundedIndex}` : undefined;

  return (
    <>
      <input
        ref={inputRef}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={hasPopover}
        aria-controls={hasPopover ? listId : undefined}
        aria-activedescendant={activeId}
        className="journey-input journey-chip-input"
        aria-label={label}
        placeholder={placeholder}
        spellCheck={false}
        autoComplete="off"
        value={value}
        onFocus={openPopover}
        onClick={() => {
          if (!open) openPopover();
        }}
        onBlur={() => {
          setOpen(false);
          setActiveIndex(-1);
        }}
        onChange={(event) => {
          setValue(event.target.value);
          setActiveIndex(-1);
          if (!open) setOpen(true);
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || event.key === "Process" || event.keyCode === 229) {
            return;
          }
          if (event.key === "ArrowDown") {
            if (loadTags === undefined) return;
            event.preventDefault();
            event.stopPropagation();
            if (!open) {
              openPopover();
              if (options.length > 0) setActiveIndex(0);
            } else if (options.length > 0) {
              setActiveIndex((prev) => (prev < 0 || prev >= options.length - 1 ? 0 : prev + 1));
            }
            return;
          }
          if (event.key === "ArrowUp") {
            if (loadTags === undefined) return;
            event.preventDefault();
            event.stopPropagation();
            if (!open) {
              openPopover();
              if (options.length > 0) setActiveIndex(options.length - 1);
            } else if (options.length > 0) {
              setActiveIndex((prev) =>
                prev <= 0 || prev >= options.length ? options.length - 1 : prev - 1,
              );
            }
            return;
          }
          if (event.key === "Escape") {
            if (hasPopover) {
              event.preventDefault();
              event.stopPropagation();
              setOpen(false);
              setActiveIndex(-1);
            } else if (open) {
              setOpen(false);
              setActiveIndex(-1);
            }
            return;
          }
          if (event.key === "Enter") {
            event.preventDefault();
            event.stopPropagation();
            if (hasPopover && boundedIndex >= 0 && boundedIndex < options.length) {
              pickOption(options[boundedIndex].text);
              return;
            }
            const next = value.trim();
            if (next === "") {
              setOpen(false);
              setActiveIndex(-1);
              return;
            }
            if (onAdd(next)) {
              setValue("");
              setActiveIndex(-1);
              setOpen(false);
            }
          }
        }}
      />
      {hasPopover &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={listRef}
            id={listId}
            role="listbox"
            aria-label="Available tags"
            data-tag-popover=""
            data-surface={surface}
            className="journey-tag-popover"
            style={style ?? undefined}
            onMouseDown={(event) => event.preventDefault()}
          >
            {options.length === 0 ? (
              <div className="journey-tag-popover-empty" role="presentation">
                {loaded.status === "loading"
                  ? "Loading tags…"
                  : query !== ""
                    ? "No matching tags"
                    : "All tags added"}
              </div>
            ) : (
              options.map((tag, index) => {
                const active = index === boundedIndex;
                return (
                  <button
                    key={tag.text}
                    id={`${listId}-opt-${index}`}
                    type="button"
                    role="option"
                    tabIndex={-1}
                    aria-selected={active}
                    aria-label={`${negating ? `Exclude #${tag.text}` : `#${tag.text}`}, ${tag.count}`}
                    data-tag-index={index}
                    data-excluded={negating ? "" : undefined}
                    className={cn(
                      "journey-tag-option",
                      active && "journey-tag-option-active",
                      negating && "journey-tag-option-excluded",
                    )}
                    onMouseEnter={() => setActiveIndex(index)}
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => pickOption(tag.text)}
                  >
                    <span className="journey-tag-option-name">
                      {negating ? `−#${tag.text}` : `#${tag.text}`}
                    </span>
                    <span className="journey-tag-option-count">{tag.count}</span>
                  </button>
                );
              })
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
