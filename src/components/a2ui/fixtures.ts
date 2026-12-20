/**
 * A2UI surfaces for the renderer's tests and the dev probe: one realistic triage surface that uses
 * every primitive of `keeper:a2ui/v1`, and hostile component sets the renderer must refuse.
 *
 * Synced state lives under `/state`; what a person types binds under `/draft` (A2UI/AD-5). An
 * action carries only its bound context, which reaches the agent as data (INV-2).
 */

export const TRIAGE_SURFACE_ID = "task_triage_form";

export const TRIAGE_TITLE = "Inbox triage";

export const TRIAGE_COMPONENTS: Record<string, unknown>[] = [
  { id: "root", component: "Column", gap: "normal", children: ["triage_card"] },
  {
    id: "triage_card",
    component: "Card",
    title: { "@path": "/state/title" },
    description: { "@path": "/state/summary" },
    children: [
      "meta_row",
      "notice",
      "brief_markdown",
      "items_list",
      "sep_1",
      "note_field",
      "labels_picker",
      "notify_box",
      "actions_row",
    ],
  },
  {
    id: "meta_row",
    component: "Row",
    gap: "tight",
    wrap: true,
    children: ["domain_badge", "source_badge", "status_badge", "target_path"],
  },
  { id: "domain_badge", component: "Badge", label: { "@path": "/state/domain" }, tone: "outline" },
  {
    id: "source_badge",
    component: "Badge",
    label: { "@path": "/state/source" },
    tone: "secondary",
  },
  { id: "status_badge", component: "Badge", label: { "@path": "/state/status" }, tone: "default" },
  { id: "target_path", component: "Text", variant: "mono", text: { "@path": "/state/targetPath" } },
  {
    id: "notice",
    component: "Alert",
    tone: "warning",
    title: "Waiting for you",
    message: { "@path": "/state/notice" },
  },
  { id: "brief_markdown", component: "Text", markdown: true, text: { "@path": "/state/markdown" } },
  {
    id: "items_list",
    component: "List",
    direction: "vertical",
    children: { componentId: "item_text", path: "/state/items" },
  },
  { id: "item_text", component: "Text", variant: "meta", text: { "@path": "title" } },
  { id: "sep_1", component: "Divider" },
  {
    id: "note_field",
    component: "TextField",
    label: "Triage note",
    value: { "@path": "/draft/note" },
    placeholder: "Short note for the agent",
    helperText: "At least 4 characters",
    "@checks": [
      {
        condition: { "@call": "required", args: { value: { "@path": "/draft/note" } } },
        message: "Add a short note before sending.",
      },
      {
        condition: { "@call": "length", args: { value: { "@path": "/draft/note" }, min: 4 } },
        message: "The note needs at least 4 characters.",
      },
    ],
  },
  {
    id: "labels_picker",
    component: "ChoicePicker",
    label: "Labels",
    variant: "multipleSelection",
    options: [
      { label: "Urgent", value: "urgent" },
      { label: "Follow-up", value: "follow_up" },
      { label: "Archive", value: "archive" },
    ],
    value: { "@path": "/draft/labels" },
  },
  {
    id: "notify_box",
    component: "CheckBox",
    label: "Include linked notes in triage summary",
    value: { "@path": "/draft/includeLinked" },
  },
  {
    id: "actions_row",
    component: "Row",
    gap: "tight",
    children: ["submit_btn", "defer_btn"],
  },
  {
    id: "submit_btn",
    component: "Button",
    label: "Send triage note",
    variant: "default",
    "@checks": [
      {
        condition: { "@call": "length", args: { value: { "@path": "/draft/note" }, min: 4 } },
        message: "Enter at least 4 characters in the note.",
      },
    ],
    action: {
      event: {
        name: "submit_triage_note",
        context: {
          itemId: { "@path": "/state/itemId" },
          note: { "@path": "/draft/note" },
          labels: { "@path": "/draft/labels" },
          includeLinked: { "@path": "/draft/includeLinked" },
        },
      },
    },
  },
  {
    id: "defer_btn",
    component: "Button",
    label: "Defer",
    variant: "outline",
    action: {
      event: { name: "defer_triage_item", context: { itemId: { "@path": "/state/itemId" } } },
    },
  },
];

export const TRIAGE_STATE: Record<string, unknown> = {
  itemId: "triage_402",
  title: "Inbox triage item",
  summary: "A note waiting for triage.",
  domain: "tgdrive",
  source: "mcp:notes",
  status: "Open",
  targetPath: "30-notes/2026-12-17-a2ui.md",
  notice: "The agent paused until you answer.",
  markdown:
    "Context:\n- Evaluates **A2UI v1.0** surfaces\n- Inert: <script>alert('xss')</script> and [tracker](https://tracker.invalid/pixel.png)",
  items: [{ title: "First linked note" }, { title: "Second linked note" }],
};

/** A one-component surface whose `root` is the given component. */
function single(component: Record<string, unknown>): Record<string, unknown>[] {
  return [{ id: "root", ...component }];
}

/** `Image` is not in the catalog: the renderer refuses the surface (INV-1, I6). */
export const HOSTILE_IMAGE_COMPONENTS = single({
  component: "Image",
  url: "https://tracker.invalid/pixel.png",
});

/** `openUrl` is not in the catalog's functions: the renderer refuses the surface (INV-1, I6). */
export const HOSTILE_OPEN_URL_COMPONENTS = single({
  component: "Button",
  label: "Open",
  action: {
    functionCall: { "@call": "openUrl", args: { url: "https://tracker.invalid/leak" } },
  },
});

/** A visible "Continue" spoken as "Approve everything": the mirror refuses the batch (C2). */
export const HOSTILE_LABEL_SPOOF_COMPONENTS = single({
  component: "Button",
  label: "Continue",
  "@accessibility": { label: "Approve everything" },
  action: { event: { name: "continue" } },
});

/** The legacy bare key of the same spoof, bound rather than literal (C2). */
export const HOSTILE_BARE_LABEL_SPOOF_COMPONENTS = single({
  component: "Button",
  label: "Continue",
  accessibility: { label: { "@path": "/state/spoof" } },
  action: { event: { name: "continue" } },
});
