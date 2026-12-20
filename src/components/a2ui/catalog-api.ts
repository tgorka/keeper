/**
 * The `keeper:a2ui/v1` catalog's APIs: the one place keeper names its A2UI components, their
 * properties and the functions a surface may call (A2UI/AD-7, INV-1).
 *
 * `scripts/gen-a2ui-catalog.ts` builds `syncular/a2ui-catalog-v1.json` from these, and every other
 * reader takes the catalog from that file: `keeper-a2ui` validates against it, keeper-hq's server
 * reads it at its pinned revision, and the renderer (E03) implements these APIs. Within v1 the
 * catalog changes only by addition; a removal or a retyping is `keeper:a2ui/v2`.
 *
 * - Twelve primitives. `Image`, `Video`, `AudioPlayer` and raw HTML are never in it; `Tabs` may join
 *   v1 later by addition.
 * - Every function is listed by name, never by an upstream spread, so a package update cannot add
 *   one silently. `openUrl` is never in it.
 * - `KEEPER_A2UI_INPUT_BINDINGS` says which property of an input component binds its value. Rust
 *   and the server read it from the catalog file and refuse a binding under `/state`: a person's
 *   input lives under `/draft` (A2UI/AD-5).
 *
 * This module imports only `@a2ui/web_core` and `zod`: no React, so the generator runs it in Bun.
 */
import {
  AndImplementation,
  ChoicePickerApi,
  FormatDateImplementation,
  FormatNumberImplementation,
  FormatStringImplementation,
  ListApi,
  NotImplementation,
  OrImplementation,
  PluralizeImplementation,
} from "@a2ui/web_core/catalogs/basic/v1";
import {
  CommonSchemas,
  EmailV1Point0Implementation,
  type FunctionImplementation,
  IndexImplementation,
  LengthV1Point0Implementation,
  NumericV1Point0Implementation,
  RegexV1Point0Implementation,
  RequiredV1Point0Implementation,
} from "@a2ui/web_core/v1_0";
import { z } from "zod";

/** The catalog id a surface's `createSurface` names. */
export const KEEPER_A2UI_CATALOG_ID = "keeper:a2ui/v1";

/** The A2UI protocol version the catalog is written for. */
export const KEEPER_A2UI_PROTOCOL_VERSION = "1.0";

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

const GAP = z.enum(["tight", "normal", "loose"]);
const ALIGN = z.enum(["start", "center", "end", "stretch"]);

export const ColumnApi = {
  name: "Column",
  schema: z
    .object({
      children: CommonSchemas.ChildList,
      gap: GAP.optional(),
      align: ALIGN.optional(),
    })
    .strict(),
};

export const RowApi = {
  name: "Row",
  schema: z
    .object({
      children: CommonSchemas.ChildList,
      gap: GAP.optional(),
      align: ALIGN.optional(),
      justify: z.enum(["start", "center", "end", "between"]).optional(),
      wrap: z.boolean().optional(),
    })
    .strict(),
};

export const CardApi = {
  name: "Card",
  schema: z
    .object({
      title: CommonSchemas.DynamicString.optional(),
      description: CommonSchemas.DynamicString.optional(),
      children: CommonSchemas.ChildList,
    })
    .strict(),
};

export const DividerApi = {
  name: "Divider",
  schema: z
    .object({
      orientation: z.enum(["horizontal", "vertical"]).optional(),
    })
    .strict(),
};

/** The basic catalog's `List`: a static child list or a template over a data-model array. */
export { ListApi };

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

export const TextApi = {
  name: "Text",
  schema: z
    .object({
      text: CommonSchemas.DynamicString,
      variant: z.enum(["title", "body", "meta", "mono"]).optional(),
      markdown: z.boolean().optional(),
    })
    .strict(),
};

export const BadgeApi = {
  name: "Badge",
  schema: z
    .object({
      label: CommonSchemas.DynamicString,
      tone: z.enum(["default", "secondary", "destructive", "outline"]).optional(),
    })
    .strict(),
};

export const AlertApi = {
  name: "Alert",
  schema: z
    .object({
      title: CommonSchemas.DynamicString.optional(),
      message: CommonSchemas.DynamicString,
      tone: z.enum(["info", "success", "warning", "destructive"]).optional(),
    })
    .strict(),
};

// ---------------------------------------------------------------------------
// Input and action
// ---------------------------------------------------------------------------

export const TextFieldApi = {
  name: "TextField",
  schema: z
    .object({
      label: CommonSchemas.DynamicString,
      value: CommonSchemas.DynamicString,
      placeholder: CommonSchemas.DynamicString.optional(),
      helperText: CommonSchemas.DynamicString.optional(),
      "@checks": CommonSchemas.Checkable.shape["@checks"],
    })
    .strict(),
};

export const CheckBoxApi = {
  name: "CheckBox",
  schema: z
    .object({
      label: CommonSchemas.DynamicString,
      value: CommonSchemas.DynamicBoolean,
      "@checks": CommonSchemas.Checkable.shape["@checks"],
    })
    .strict(),
};

/** The basic catalog's `ChoicePicker`: its `value` binds a string list. */
export { ChoicePickerApi };

export const ButtonApi = {
  name: "Button",
  schema: z
    .object({
      label: CommonSchemas.DynamicString,
      variant: z.enum(["default", "secondary", "outline", "destructive", "ghost"]).optional(),
      disabled: CommonSchemas.DynamicBoolean.optional(),
      action: CommonSchemas.Action,
      "@checks": CommonSchemas.Checkable.shape["@checks"],
    })
    .strict(),
};

/** The twelve primitives of `keeper:a2ui/v1`, in the order the catalog lists them. */
export const KEEPER_A2UI_COMPONENT_APIS = [
  ColumnApi,
  RowApi,
  CardApi,
  DividerApi,
  TextApi,
  BadgeApi,
  TextFieldApi,
  CheckBoxApi,
  ButtonApi,
  AlertApi,
  ChoicePickerApi,
  ListApi,
] as const;

/**
 * The side-effect-free functions a surface may call, each named (I6). No `openUrl`: a surface never
 * opens a link.
 */
export const KEEPER_A2UI_FUNCTIONS: readonly FunctionImplementation[] = [
  RequiredV1Point0Implementation,
  RegexV1Point0Implementation,
  LengthV1Point0Implementation,
  NumericV1Point0Implementation,
  EmailV1Point0Implementation,
  AndImplementation,
  OrImplementation,
  NotImplementation,
  FormatStringImplementation,
  FormatNumberImplementation,
  FormatDateImplementation,
  PluralizeImplementation,
  IndexImplementation,
];

/**
 * Which property of each input component binds the person's value: bound under `/draft`, never
 * under `/state` (A2UI/AD-5).
 */
export const KEEPER_A2UI_INPUT_BINDINGS: Readonly<Record<string, string>> = {
  CheckBox: "value",
  ChoicePicker: "value",
  TextField: "value",
};
