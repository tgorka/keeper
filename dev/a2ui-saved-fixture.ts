/** Invented data for the page of saved panels: a bird count somebody's agent keeps, and two drives. */
import type { MemoryDomain } from "@/lib/stores/a2ui/memory-drive";

export const BIRDS_ID = "dawn_bird_count";
export const BIRDS_TITLE = "Dawn bird count";

export const BIRDS_COMPONENTS: Record<string, unknown>[] = [
  {
    id: "root",
    component: "Column",
    children: ["head", "about", "line1", "birds", "line2", "note", "send"],
  },
  { id: "head", component: "Row", justify: "between", children: ["hide", "day"] },
  { id: "hide", component: "Text", variant: "title", text: { "@path": "/state/hide" } },
  { id: "day", component: "Badge", tone: "secondary", label: { "@path": "/state/day" } },
  { id: "about", component: "Text", variant: "meta", text: { "@path": "/state/about" } },
  { id: "line1", component: "Divider" },
  { id: "birds", component: "List", children: { componentId: "bird", path: "/state/birds" } },
  { id: "bird", component: "Row", justify: "between", children: ["bird_name", "bird_count"] },
  { id: "bird_name", component: "Text", text: { "@path": "name" } },
  { id: "bird_count", component: "Text", variant: "mono", text: { "@path": "count" } },
  { id: "line2", component: "Divider" },
  {
    id: "note",
    component: "TextField",
    label: "Field note",
    placeholder: "Add a note for the agent",
    value: { "@path": "/draft/note" },
  },
  {
    id: "send",
    component: "Button",
    variant: "secondary",
    label: "Send note",
    action: { event: { name: "send_note", context: { note: { "@path": "/draft/note" } } } },
  },
];

export const birds = (egret: number, heron: number, warbler: number, kingfisher = 1) => ({
  hide: "North hide",
  day: "18 June",
  about: "Birds seen along the reed bed",
  birds: [
    { name: "Little egret", count: String(egret) },
    { name: "Grey heron", count: String(heron) },
    { name: "Reed warbler", count: String(warbler) },
    { name: "Kingfisher", count: String(kingfisher) },
  ],
});

export const HARBOR: MemoryDomain = {
  name: "harbor",
  displayName: "Harbor",
  kind: "personal",
  readers: ["Wren"],
  saidOutside: true,
};

export const MARSH: MemoryDomain = {
  name: "marshwatch",
  displayName: "Marsh watch",
  kind: "group",
  readers: ["Wren", "Teal", "Sedge", "Rail", "Plover", "Knot"],
  saidOutside: true,
};
