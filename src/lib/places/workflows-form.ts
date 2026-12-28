/**
 * Workflow start form: schema-driven field generation, checked 16 KiB JSON object fallback,
 * identifier validation, and persistent drafts (story 5.4, C5-REQ-12).
 */
import type { PlaceChoice, PlaceField } from "@/components/graph-journey/places/contract";
import { writesWhenAsked } from "@/lib/draft-writes";
import { KEPT } from "@/lib/field-marks";
import { justStored } from "@/lib/work-at-close";

/** Maximum inline input size in UTF-8 bytes (16 KiB, `keeper-hq/docs/jobs.md`). */
export const WORKFLOW_INPUT_MAX_BYTES = 16_384;
/** Top-level input key stamped by the runner with claimed domain and job id; callers may not set it. */
export const RESERVED_INPUT_FIELD = "keeper";
const RESERVED_KEEPER_ERROR = 'The field "keeper" is reserved for the workflow runner.';

const WORKFLOW_NAME_MAX_BYTES = 128;
const WORKFLOW_VERSION_MAX_BYTES = 64;
const SAFE_IDENT_RE = /^[a-z0-9][a-z0-9._-]*$/;

const encoder = new TextEncoder();

export function utf8Bytes(text: string): number {
  return encoder.encode(text).length;
}

/** Validate a workflow name or version matching `keeper-cli workflows` / `docs/jobs.md`. */
export function validateWorkflowIdentifier(
  value: string,
  kind: "workflow" | "version",
): string | null {
  const trimmed = value.trim();
  const max = kind === "workflow" ? WORKFLOW_NAME_MAX_BYTES : WORKFLOW_VERSION_MAX_BYTES;
  const label = kind === "workflow" ? "Workflow name" : "Version";
  if (trimmed.length === 0) return `${label} is required.`;
  if (utf8Bytes(trimmed) > max) return `${label} must be at most ${max} bytes.`;
  if (trimmed.includes("..") || !SAFE_IDENT_RE.test(trimmed)) {
    return `${label} must start with a lowercase letter or digit and use only a-z, 0-9, '.', '-' or '_'.`;
  }
  return null;
}

/** A single property of a workflow's known JSON Schema object. */
export interface WorkflowSchemaProperty {
  type: "string" | "number" | "integer" | "boolean";
  title?: string;
  description?: string;
  enum?: readonly string[];
  default?: string | number | boolean;
}

/** Object JSON Schema describing a workflow's input form when one is known. */
export interface WorkflowInputSchema {
  type: "object";
  properties: Readonly<Record<string, WorkflowSchemaProperty>>;
  required?: readonly string[];
}

export type CheckedInput =
  | { ok: true; value: Record<string, unknown>; json: string; bytes: number }
  | { ok: false; error: string };

/**
 * Parse and check a raw JSON object input before sending.
 * Ensures valid JSON, a plain JSON object (never array/null/primitive), and <= 16 KiB UTF-8.
 */
export function validateWorkflowJsonInput(raw: string): CheckedInput {
  const trimmed = raw.trim();
  const source = trimmed.length === 0 ? "{}" : trimmed;
  let parsed: unknown;
  try {
    parsed = JSON.parse(source);
  } catch {
    return { ok: false, error: "Input must be valid JSON." };
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return { ok: false, error: 'Input must be a JSON object (for example {"drive": "alpha"}).' };
  }
  const value = parsed as Record<string, unknown>;
  if (Object.keys(value).includes(RESERVED_INPUT_FIELD)) {
    return { ok: false, error: RESERVED_KEEPER_ERROR };
  }
  const json = JSON.stringify(value);
  const bytes = utf8Bytes(json);
  if (bytes > WORKFLOW_INPUT_MAX_BYTES) {
    return {
      ok: false,
      error: `Input is ${bytes.toLocaleString()} bytes; the maximum is ${WORKFLOW_INPUT_MAX_BYTES.toLocaleString()} bytes (16 KiB).`,
    };
  }
  return { ok: true, value, json, bytes };
}

/**
 * Check the complete `workflow.run` job input envelope (`{ refs: [], params: { workflow, version, input } }`)
 * against the server's 16 KiB inline bound (`jobInlineMaxBytes`).
 */
export function validateJobInputEnvelope(
  workflow: string,
  version: string,
  input: Record<string, unknown>,
): string | null {
  if (Object.keys(input).includes(RESERVED_INPUT_FIELD)) {
    return RESERVED_KEEPER_ERROR;
  }
  const envelope = JSON.stringify({
    refs: [],
    params: { workflow: workflow.trim(), version: version.trim(), input },
  });
  const bytes = utf8Bytes(envelope);
  if (bytes > WORKFLOW_INPUT_MAX_BYTES) {
    return `Job input is ${bytes.toLocaleString()} bytes; the maximum is ${WORKFLOW_INPUT_MAX_BYTES.toLocaleString()} bytes (16 KiB).`;
  }
  return null;
}

/** Build `PlaceField` and `PlaceChoice` controls from a known `WorkflowInputSchema`. */
export function buildSchemaControls(
  schema: WorkflowInputSchema,
  values: Readonly<Record<string, string>>,
  onChange: (key: string, next: string) => void,
): { fields: PlaceField[]; choices: PlaceChoice[] } {
  const required = new Set(schema.required ?? []);
  const fields: PlaceField[] = [];
  const choices: PlaceChoice[] = [];

  for (const [key, prop] of Object.entries(schema.properties)) {
    const labelBase = prop.title?.trim() || key;
    const label = required.has(key) ? `${labelBase} (required)` : labelBase;
    const raw = values[key] ?? (prop.default !== undefined ? String(prop.default) : "");

    if (prop.type === "boolean") {
      choices.push({
        id: `schema:${key}`,
        label,
        value: raw === "true" ? "true" : raw === "false" ? "false" : null,
        options: [
          { id: "true", label: "Yes" },
          { id: "false", label: "No" },
        ],
        choose: (next) => onChange(key, next),
      });
      continue;
    }

    if (prop.type === "string" && prop.enum && prop.enum.length > 0) {
      choices.push({
        id: `schema:${key}`,
        label,
        value: prop.enum.includes(raw) ? raw : null,
        options: prop.enum.map((option) => ({ id: option, label: option })),
        choose: (next) => onChange(key, next),
      });
      continue;
    }

    fields.push({
      id: `schema:${key}`,
      label,
      value: raw,
      placeholder: prop.description ?? (prop.type === "string" ? "" : "0"),
      typed: KEPT,
      change: (next) => onChange(key, next),
    });
  }

  return { fields, choices };
}

/** Validate and coerce schema-form string values into a checked JSON object (<= 16 KiB). */
export function validateSchemaFormValues(
  schema: WorkflowInputSchema,
  values: Readonly<Record<string, string>>,
): CheckedInput {
  const required = new Set(schema.required ?? []);
  const out: Record<string, unknown> = {};

  for (const [key, prop] of Object.entries(schema.properties)) {
    if (key === RESERVED_INPUT_FIELD) {
      return { ok: false, error: RESERVED_KEEPER_ERROR };
    }
    const label = prop.title?.trim() || key;
    const hasExplicit = Object.keys(values).includes(key);
    const raw = hasExplicit ? values[key] : prop.default !== undefined ? String(prop.default) : "";
    const trimmed = raw.trim();

    if (trimmed.length === 0) {
      if (required.has(key)) {
        return { ok: false, error: `${label} is required.` };
      }
      continue;
    }

    if (prop.type === "boolean") {
      if (trimmed !== "true" && trimmed !== "false") {
        return { ok: false, error: `${label} must be Yes or No.` };
      }
      out[key] = trimmed === "true";
    } else if (prop.type === "integer") {
      const n = Number(trimmed);
      if (!Number.isInteger(n)) {
        return { ok: false, error: `${label} must be a whole number.` };
      }
      out[key] = n;
    } else if (prop.type === "number") {
      const n = Number(trimmed);
      if (!Number.isFinite(n)) {
        return { ok: false, error: `${label} must be a number.` };
      }
      out[key] = n;
    } else {
      if (prop.enum && prop.enum.length > 0 && !prop.enum.includes(raw)) {
        return { ok: false, error: `${label} must be one of: ${prop.enum.join(", ")}.` };
      }
      out[key] = raw;
    }
  }

  const json = JSON.stringify(out);
  const bytes = utf8Bytes(json);
  if (bytes > WORKFLOW_INPUT_MAX_BYTES) {
    return {
      ok: false,
      error: `Input is ${bytes.toLocaleString()} bytes; the maximum is ${WORKFLOW_INPUT_MAX_BYTES.toLocaleString()} bytes (16 KiB).`,
    };
  }
  return { ok: true, value: out, json, bytes };
}

// ── Persistent drafts ────────────────────────────────────────────────────────────────────────

const DRAFT_PREFIX = "keeper.workflows.draft.v1:";
const memoryDrafts = new Map<string, string>();

export interface WorkflowStartDraft {
  workflow: string;
  version: string;
  jsonInput: string;
  schemaValues: Record<string, string>;
}

export const EMPTY_START_DRAFT: WorkflowStartDraft = {
  workflow: "",
  version: "1",
  jsonInput: "{}",
  schemaValues: {},
};

/** The drafts the browser's store did not take: they are in this page alone. */
const unwritten = new Set<string>();
writesWhenAsked(
  () => unwritten.size === 0,
  () => [...unwritten].map((key) => ({ key })),
);

function storageGet(key: string): string | null {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage.getItem(key);
    }
  } catch {
    // Fallback to in-memory map when localStorage is unavailable.
  }
  return memoryDrafts.get(key) ?? null;
}

function storageSet(key: string, value: string): void {
  memoryDrafts.set(key, value);
  unwritten.add(key);
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.setItem(key, value);
      unwritten.delete(key);
      justStored(key);
    }
  } catch {
    // Best-effort persistence.
  }
}

function storageRemove(key: string): void {
  memoryDrafts.delete(key);
  unwritten.delete(key);
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.removeItem(key);
    }
  } catch {
    // Best-effort cleanup.
  }
}

export function loadStartDraft(targetKey: string): WorkflowStartDraft {
  const raw = storageGet(`${DRAFT_PREFIX}start:${targetKey}`);
  if (raw === null) return { ...EMPTY_START_DRAFT, schemaValues: {} };
  try {
    const parsed = JSON.parse(raw) as Partial<WorkflowStartDraft>;
    return {
      workflow: typeof parsed.workflow === "string" ? parsed.workflow : "",
      version: typeof parsed.version === "string" ? parsed.version : "1",
      jsonInput: typeof parsed.jsonInput === "string" ? parsed.jsonInput : "{}",
      schemaValues:
        typeof parsed.schemaValues === "object" &&
        parsed.schemaValues !== null &&
        !Array.isArray(parsed.schemaValues)
          ? Object.fromEntries(
              Object.entries(parsed.schemaValues).filter(
                (entry): entry is [string, string] => typeof entry[1] === "string",
              ),
            )
          : {},
    };
  } catch {
    return { ...EMPTY_START_DRAFT, schemaValues: {} };
  }
}

export function saveStartDraft(targetKey: string, draft: WorkflowStartDraft): void {
  storageSet(`${DRAFT_PREFIX}start:${targetKey}`, JSON.stringify(draft));
}

export function clearStartDraft(targetKey: string): void {
  storageRemove(`${DRAFT_PREFIX}start:${targetKey}`);
}

export function loadAnswerReasonDraft(questionKey: string): string {
  return storageGet(`${DRAFT_PREFIX}answer:${questionKey}`) ?? "";
}

export function saveAnswerReasonDraft(questionKey: string, reason: string): void {
  if (reason.length === 0) {
    storageRemove(`${DRAFT_PREFIX}answer:${questionKey}`);
  } else {
    storageSet(`${DRAFT_PREFIX}answer:${questionKey}`, reason);
  }
}

export function clearAnswerReasonDraft(questionKey: string): void {
  storageRemove(`${DRAFT_PREFIX}answer:${questionKey}`);
}
