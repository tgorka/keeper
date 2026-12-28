/**
 * keeper's renderer of the `keeper:a2ui/v1` catalog: one React implementation per primitive of
 * `catalog-api.ts`, drawn with the Keeper Room primitives (A2UI/AD-7, INV-1, INV-6).
 *
 * - The catalog is closed. Its components and functions are exactly the catalog file's
 *   (`syncular/a2ui-catalog-v1.json`); `Image`, `Video`, `AudioPlayer` and `openUrl` are not in it,
 *   so the processor refuses a surface that names one.
 * - Every bound value is coerced (`asText`, `asBool`, `asStringList`): an agent's object, array or
 *   `"false"` renders as nothing, never as a crash.
 * - Markdown `Text` goes through `AgentAnswer`, the one renderer for agent-authored Markdown: no
 *   HTML, no image, no clickable link.
 * - A button is disabled while its surface's action awaits Rust's answer (I5).
 * - A container draws at most `a2uiTemplateMaxItems` children: `@a2ui/web_core` materialises a
 *   template bound to a long list up to 10,000 of them.
 */
import { createComponentImplementation, type ReactCatalogComponent } from "@a2ui/react";
import { Catalog, type ResolvedChildRef } from "@a2ui/web_core";
import {
  createContext,
  Fragment,
  type ReactNode,
  useContext,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import {
  AlertApi,
  BadgeApi,
  ButtonApi,
  CardApi,
  CheckBoxApi,
  ChoicePickerApi,
  ColumnApi,
  DividerApi,
  KEEPER_A2UI_CATALOG_ID,
  KEEPER_A2UI_FUNCTIONS,
  ListApi,
  RowApi,
  TextApi,
  TextFieldApi,
} from "@/components/a2ui/catalog-api";
import { asBool, asStringList, asText } from "@/components/a2ui/coerce";
import { AgentAnswer } from "@/components/agents/agent-answer";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Lamp, type LampState } from "@/components/ui/lamp";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Separator } from "@/components/ui/separator";
import { type FieldMark, savedWhen } from "@/lib/field-marks";
import { cn } from "@/lib/utils";
import A2UI_LIMITS from "../../../syncular/limits.json";

/** Whether the enclosing surface has an action awaiting its answer: buttons stay disabled (I5). */
export const A2uiActionPendingContext = createContext<boolean>(false);
/** The id of the last action of the enclosing surface that was taken, or `null`. */
export const A2uiActionTakenContext = createContext<string | null>(null);

/**
 * The children a container draws: at most `a2uiTemplateMaxItems` (`syncular/limits.json`), the
 * bound on a template's items, where `@a2ui/web_core` stops only at 10,000.
 */
export function boundedChildren<Child>(children: readonly Child[] | undefined): readonly Child[] {
  if (children === undefined) {
    return [];
  }
  return children.length > A2UI_LIMITS.a2uiTemplateMaxItems
    ? children.slice(0, A2UI_LIMITS.a2uiTemplateMaxItems)
    : children;
}

function renderChildRef(
  child: string | ResolvedChildRef,
  buildChild: (id: string, basePath?: string) => ReactNode,
): ReactNode {
  if (typeof child === "string") {
    return <Fragment key={child}>{buildChild(child)}</Fragment>;
  }
  return (
    <Fragment key={`${child.id}:${child.basePath}`}>
      {buildChild(child.id, child.basePath)}
    </Fragment>
  );
}

const GAP_CLASS = {
  tight: "gap-1.5",
  normal: "gap-3",
  loose: "gap-4",
} as const;

const ALIGN_CLASS = {
  start: "items-start",
  center: "items-center",
  end: "items-end",
  stretch: "items-stretch",
} as const;

const JUSTIFY_CLASS = {
  start: "justify-start",
  center: "justify-center",
  end: "justify-end",
  between: "justify-between",
} as const;

/** The validation messages a component shows, coerced. */
function errorsOf(validationErrors: readonly unknown[] | undefined): string[] {
  return (validationErrors ?? []).map(asText).filter((error) => error.length > 0);
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

const KeeperColumn = createComponentImplementation(ColumnApi, ({ props, buildChild }) => (
  <div
    className={cn(
      "flex flex-col",
      GAP_CLASS[props.gap ?? "normal"],
      ALIGN_CLASS[props.align ?? "stretch"],
    )}
  >
    {boundedChildren(props.children).map((child) => renderChildRef(child, buildChild))}
  </div>
));

const KeeperRow = createComponentImplementation(RowApi, ({ props, buildChild }) => (
  <div
    className={cn(
      "flex flex-row",
      GAP_CLASS[props.gap ?? "normal"],
      ALIGN_CLASS[props.align ?? "center"],
      JUSTIFY_CLASS[props.justify ?? "start"],
      props.wrap === false ? "flex-nowrap" : "flex-wrap",
    )}
  >
    {boundedChildren(props.children).map((child) => renderChildRef(child, buildChild))}
  </div>
));

const KeeperCard = createComponentImplementation(CardApi, ({ props, buildChild }) => {
  const title = asText(props.title);
  const description = asText(props.description);
  return (
    <Card size="sm" className="border border-border">
      {(title !== "" || description !== "") && (
        <CardHeader>
          {title !== "" ? <CardTitle>{title}</CardTitle> : null}
          {description !== "" ? <CardDescription>{description}</CardDescription> : null}
        </CardHeader>
      )}
      <CardContent className="flex flex-col gap-3">
        {boundedChildren(props.children).map((child) => renderChildRef(child, buildChild))}
      </CardContent>
    </Card>
  );
});

const KeeperDivider = createComponentImplementation(DividerApi, ({ props }) => {
  const orientation = props.orientation ?? "horizontal";
  return (
    <Separator
      orientation={orientation}
      className={orientation === "vertical" ? "min-h-4" : undefined}
    />
  );
});

const KeeperList = createComponentImplementation(ListApi, ({ props, buildChild }) => (
  <ul
    // biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away (list-none)
    role="list"
    className={cn(
      "m-0 flex list-none p-0",
      props.direction === "horizontal" ? "flex-row flex-wrap" : "flex-col",
      GAP_CLASS.normal,
      ALIGN_CLASS[props.align ?? "stretch"],
    )}
  >
    {boundedChildren(props.children).map((child) => (
      <li
        // biome-ignore lint/a11y/noRedundantRoles: the items of a list-none list lose their role in WebKit too
        role="listitem"
        key={typeof child === "string" ? child : `${child.id}:${child.basePath}`}
      >
        {renderChildRef(child, buildChild)}
      </li>
    ))}
  </ul>
));

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

const TEXT_VARIANT_CLASS = {
  title: "text-title font-semibold text-foreground",
  body: "text-sm text-foreground",
  meta: "text-meta text-muted-foreground",
  mono: "font-mono text-xs text-foreground break-all",
} as const;

const KeeperText = createComponentImplementation(TextApi, ({ props }) => {
  const value = asText(props.text);
  if (props.markdown === true) {
    return (
      <div className="text-sm text-foreground">
        <AgentAnswer body={value} />
      </div>
    );
  }
  return (
    <p
      className={cn("whitespace-pre-wrap break-words", TEXT_VARIANT_CLASS[props.variant ?? "body"])}
    >
      {value}
    </p>
  );
});

const KeeperBadge = createComponentImplementation(BadgeApi, ({ props }) => (
  <Badge variant={props.tone ?? "secondary"}>{asText(props.label)}</Badge>
));

type AlertTone = "info" | "success" | "warning" | "destructive";

/** Each tone's lamp: the shape carries the state, never colour alone (DESIGN.md). */
const ALERT_TONE: Record<AlertTone, { lamp: LampState; word: string }> = {
  info: { lamp: "idle", word: "Info" },
  success: { lamp: "live", word: "Success" },
  warning: { lamp: "working", word: "Warning" },
  destructive: { lamp: "fault", word: "Error" },
};

/** A tone's lamp and word; a tone the table lacks reads as `info`, never as a crash. */
export function alertTone(tone: string | undefined): { lamp: LampState; word: string } {
  return tone !== undefined && Object.keys(ALERT_TONE).includes(tone)
    ? ALERT_TONE[tone as AlertTone]
    : ALERT_TONE.info;
}

const KeeperAlert = createComponentImplementation(AlertApi, ({ props }) => {
  const tone = props.tone ?? "info";
  const { lamp, word } = alertTone(tone);
  const title = asText(props.title);
  const destructive = tone === "destructive";
  return (
    <Alert
      variant={destructive ? "destructive" : "default"}
      role={destructive ? "alert" : "status"}
    >
      <AlertTitle className="flex items-center gap-2">
        <Lamp state={lamp} label={null} />
        <span className="text-meta text-muted-foreground">{word}</span>
        {title !== "" ? <span>{title}</span> : null}
      </AlertTitle>
      <AlertDescription>{asText(props.message)}</AlertDescription>
    </Alert>
  );
});

// ---------------------------------------------------------------------------
// Input and action
// ---------------------------------------------------------------------------

/**
 * Whether what stands in a field went to the agent with the last action: it is no unsaved text then, though it stays there. Before one
 * was taken the field says nothing, and what a person typed counts as not kept.
 */
function useSentMark(value: string): FieldMark | null {
  const isPending = useContext(A2uiActionPendingContext);
  const taken = useContext(A2uiActionTakenContext);
  const latest = useRef(value);
  latest.current = value;
  /** What stood here as the action went. */
  const given = useRef<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);
  useLayoutEffect(() => {
    if (isPending) given.current = latest.current;
  }, [isPending]);
  useLayoutEffect(() => {
    if (taken !== null && given.current !== null) setSent(given.current);
  }, [taken]);
  return sent === null ? null : savedWhen(value === sent);
}

const KeeperTextField = createComponentImplementation(
  TextFieldApi,
  ({ props, accessibilityRef, validationErrorsRef }) => {
    const inputId = useId();
    const errors = errorsOf(props.validationErrors);
    const helperText = asText(props.helperText);
    const value = asText(props.value);
    const sentMark = useSentMark(value);
    return (
      <div className="flex flex-col gap-1.5">
        <Label htmlFor={inputId}>{asText(props.label)}</Label>
        <Input
          {...sentMark}
          ref={accessibilityRef}
          id={inputId}
          type="text"
          value={value}
          placeholder={asText(props.placeholder)}
          aria-invalid={errors.length > 0 || undefined}
          onChange={(event) => {
            props.setValue(event.target.value);
          }}
        />
        {errors.length > 0 ? (
          <p ref={validationErrorsRef} className="text-meta text-destructive">
            {errors.join(" ")}
          </p>
        ) : helperText !== "" ? (
          <p className="text-meta text-muted-foreground">{helperText}</p>
        ) : null}
      </div>
    );
  },
);

const KeeperCheckBox = createComponentImplementation(
  CheckBoxApi,
  ({ props, accessibilityRef, validationErrorsRef }) => {
    const checkboxId = useId();
    const errors = errorsOf(props.validationErrors);
    return (
      <div className="flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <Checkbox
            ref={accessibilityRef}
            id={checkboxId}
            checked={asBool(props.value)}
            aria-invalid={errors.length > 0 || undefined}
            onCheckedChange={(checked) => {
              props.setValue(checked === true);
            }}
          />
          <Label htmlFor={checkboxId} className="cursor-pointer font-normal">
            {asText(props.label)}
          </Label>
        </div>
        {errors.length > 0 ? (
          <p ref={validationErrorsRef} className="text-meta text-destructive">
            {errors.join(" ")}
          </p>
        ) : null}
      </div>
    );
  },
);

/**
 * `displayStyle` and `filterable` are accepted and drawn as the default style: a closed list of
 * radio buttons (one choice) or checkboxes (several).
 */
const KeeperChoicePicker = createComponentImplementation(
  ChoicePickerApi,
  ({ props, accessibilityRef, validationErrorsRef }) => {
    const groupId = useId();
    const errors = errorsOf(props.validationErrors);
    const selected = asStringList(props.value);
    // One option per value, the first: a repeated value would share a key and toggle together.
    const seen = new Set<string>();
    const options = (Array.isArray(props.options) ? props.options : [])
      .map((option) => ({ label: asText(option?.label), value: asText(option?.value) }))
      .filter((option) => !seen.has(option.value) && seen.add(option.value) !== undefined);
    const label = asText(props.label);
    const labelId = `${groupId}-label`;
    const single = props.variant !== "multipleSelection";
    return (
      <div className="flex flex-col gap-1.5">
        {label !== "" ? (
          <p id={labelId} className="text-sm font-medium text-foreground">
            {label}
          </p>
        ) : null}
        {single ? (
          <RadioGroup
            ref={accessibilityRef}
            aria-labelledby={label !== "" ? labelId : undefined}
            aria-invalid={errors.length > 0 || undefined}
            className="gap-2"
            value={selected[0] ?? ""}
            onValueChange={(value) => {
              props.setValue([value]);
            }}
          >
            {options.map((option, index) => (
              <div key={option.value} className="flex items-center gap-2">
                <RadioGroupItem id={`${groupId}-${index}`} value={option.value} />
                <Label htmlFor={`${groupId}-${index}`} className="cursor-pointer font-normal">
                  {option.label}
                </Label>
              </div>
            ))}
          </RadioGroup>
        ) : (
          <fieldset
            ref={accessibilityRef}
            aria-labelledby={label !== "" ? labelId : undefined}
            className="m-0 flex min-w-0 flex-col gap-2 border-0 p-0"
          >
            {options.map((option, index) => (
              <div key={option.value} className="flex items-center gap-2">
                <Checkbox
                  id={`${groupId}-${index}`}
                  checked={selected.includes(option.value)}
                  onCheckedChange={(checked) => {
                    const rest = selected.filter((value) => value !== option.value);
                    props.setValue(checked === true ? [...rest, option.value] : rest);
                  }}
                />
                <Label htmlFor={`${groupId}-${index}`} className="cursor-pointer font-normal">
                  {option.label}
                </Label>
              </div>
            ))}
          </fieldset>
        )}
        {errors.length > 0 ? (
          <p ref={validationErrorsRef} className="text-meta text-destructive">
            {errors.join(" ")}
          </p>
        ) : null}
      </div>
    );
  },
);

const KeeperButton = createComponentImplementation(ButtonApi, ({ props, accessibilityRef }) => {
  const pending = useContext(A2uiActionPendingContext);
  const disabled = asBool(props.disabled) || props.isValid === false || pending;
  return (
    <Button
      ref={accessibilityRef}
      type="button"
      size="sm"
      variant={props.variant ?? "default"}
      disabled={disabled}
      aria-busy={pending || undefined}
      onClick={() => {
        if (!disabled && props.action) {
          void props.action();
        }
      }}
    >
      {asText(props.label)}
    </Button>
  );
});

/** The twelve implementations of `keeper:a2ui/v1`. */
export const KEEPER_A2UI_COMPONENTS: ReactCatalogComponent[] = [
  KeeperColumn,
  KeeperRow,
  KeeperCard,
  KeeperDivider,
  KeeperText,
  KeeperBadge,
  KeeperTextField,
  KeeperCheckBox,
  KeeperButton,
  KeeperAlert,
  KeeperChoicePicker,
  KeeperList,
];

/** The closed catalog keeper's renderer draws. */
export const keeperA2uiCatalog = new Catalog<ReactCatalogComponent>(
  KEEPER_A2UI_CATALOG_ID,
  "1.0",
  KEEPER_A2UI_COMPONENTS,
  [...KEEPER_A2UI_FUNCTIONS],
);
