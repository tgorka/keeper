import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  alertTone,
  boundedChildren,
  KEEPER_A2UI_COMPONENTS,
  keeperA2uiCatalog,
} from "@/components/a2ui/catalog";
import { KEEPER_A2UI_COMPONENT_APIS, KEEPER_A2UI_FUNCTIONS } from "@/components/a2ui/catalog-api";
import { asBool, asStringList, asText } from "@/components/a2ui/coerce";
import { TRIAGE_COMPONENTS, TRIAGE_STATE, TRIAGE_SURFACE_ID } from "@/components/a2ui/fixtures";
import A2uiSurfaceView from "@/components/a2ui/surface-view";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import CATALOG from "../../../syncular/a2ui-catalog-v1.json";
import A2UI_LIMITS from "../../../syncular/limits.json";

async function drawSurface(surfaceId: string, components: Record<string, unknown>[], state = {}) {
  const fake = createMemoryA2uiTransport();
  fake.agent.upsert(surfaceId, { components, state });
  const report = vi.fn();
  const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
  mirror.start();
  let container: HTMLElement = document.body;
  await act(async () => {
    ({ container } = render(<A2uiSurfaceView mirror={mirror} surfaceId={surfaceId} />));
  });
  return { fake, mirror, report, container };
}

describe("the keeper:a2ui/v1 renderer catalog (INV-1)", () => {
  it("REQ-12 I6 implements exactly the catalog file's components and functions", () => {
    expect(KEEPER_A2UI_COMPONENTS.map((component) => component.name).sort()).toEqual(
      [...CATALOG.components].sort(),
    );
    expect([...keeperA2uiCatalog.components.keys()].sort()).toEqual([...CATALOG.components].sort());
    expect([...keeperA2uiCatalog.functions.keys()].sort()).toEqual([...CATALOG.functions].sort());
    expect(KEEPER_A2UI_COMPONENTS).toHaveLength(12);
    expect(CATALOG.functions).toHaveLength(13);
    expect(KEEPER_A2UI_COMPONENTS.map((component) => component.schema)).toEqual(
      KEEPER_A2UI_COMPONENT_APIS.map((api) => api.schema),
    );
    expect(keeperA2uiCatalog.id).toBe(CATALOG.catalogId);
    for (const banned of ["Image", "Video", "AudioPlayer", "Tabs"]) {
      expect(keeperA2uiCatalog.components.has(banned)).toBe(false);
    }
    expect(keeperA2uiCatalog.functions.has("openUrl")).toBe(false);
    expect(KEEPER_A2UI_FUNCTIONS.map((fn) => fn.name)).not.toContain("openUrl");
  });

  it("C1/I8 coerces hostile values: text from strings and finite numbers, true only from true", () => {
    expect(asText({ nested: 1 })).toBe("");
    expect(asText(["a", "b"])).toBe("");
    expect(asText(null)).toBe("");
    expect(asText(true)).toBe("");
    expect(asText(Number.NaN)).toBe("");
    expect(asText(42)).toBe("42");
    expect(asBool("false")).toBe(false);
    expect(asBool(1)).toBe(false);
    expect(asBool(true)).toBe(true);
    expect(asStringList(["a", 1, null, "b"])).toEqual(["a", "b"]);
    expect(asStringList("a")).toEqual([]);
  });

  it("draws every primitive of the triage surface", async () => {
    const { container, mirror } = await drawSurface(
      TRIAGE_SURFACE_ID,
      TRIAGE_COMPONENTS,
      TRIAGE_STATE,
    );
    expect(await screen.findByText("Inbox triage item")).toBeInTheDocument(); // Card
    expect(screen.getByText("A note waiting for triage.")).toBeInTheDocument();
    expect(screen.getByText("tgdrive")).toBeInTheDocument(); // Badge, Row
    expect(screen.getByText("30-notes/2026-12-17-a2ui.md")).toBeInTheDocument(); // Text
    expect(screen.getByRole("status")).toHaveTextContent("The agent paused until you answer."); // Alert
    expect(container.querySelector('[data-slot="lamp"][data-state="working"]')).not.toBeNull();
    const list = screen.getByText("First linked note").closest("ul"); // List, over /state/items
    expect(list?.querySelectorAll(":scope > li")).toHaveLength(2);
    expect(list).toHaveTextContent("Second linked note");
    expect(container.querySelector('[data-slot="separator"]')).not.toBeNull(); // Divider
    expect(screen.getByLabelText("Triage note")).toBeInTheDocument(); // TextField
    expect(screen.getByRole("checkbox", { name: "Urgent" })).toBeInTheDocument(); // ChoicePicker
    expect(
      screen.getByRole("checkbox", { name: "Include linked notes in triage summary" }),
    ).toBeInTheDocument(); // CheckBox
    expect(screen.getByRole("button", { name: "Defer" })).toBeEnabled(); // Button
    expect(container.querySelector(".flex-col")).not.toBeNull(); // Column
    expect(mirror.store.getState().errors).toEqual([]);
  });

  it('C1/I8 draws an object as no text, an array as no badge label, and "false" unchecked', async () => {
    const { report, mirror } = await drawSurface(
      "hostile_bindings",
      [
        { id: "root", component: "Column", children: ["title", "badge", "box"] },
        { id: "title", component: "Text", text: { "@path": "/state/object" } },
        { id: "badge", component: "Badge", label: { "@path": "/state/array" } },
        { id: "box", component: "CheckBox", label: "Flag", value: { "@path": "/state/flag" } },
      ],
      { object: { evil: "object" }, array: ["a", "b"], flag: "false" },
    );
    const box = await screen.findByRole("checkbox", { name: "Flag" });
    expect(box).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByText(/evil/)).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(report).not.toHaveBeenCalled();
    expect(mirror.store.getState().errors).toEqual([]);
  });

  it("C4 draws at most a2uiTemplateMaxItems children of a template, in a list with its roles", async () => {
    const max = A2UI_LIMITS.a2uiTemplateMaxItems;
    const items = Array.from({ length: max + 100 }, (_, index) => ({ title: `Item ${index}` }));
    await drawSurface(
      "long_list",
      [
        { id: "root", component: "List", children: { componentId: "row", path: "/state/items" } },
        { id: "row", component: "Text", text: { "@path": "title" } },
      ],
      { items },
    );
    const list = await screen.findByRole("list");
    expect(list).toHaveAttribute("role", "list");
    const rows = list.querySelectorAll(":scope > li");
    expect(rows).toHaveLength(max);
    expect(rows[0]).toHaveAttribute("role", "listitem");
    expect(screen.getByText(`Item ${max - 1}`)).toBeInTheDocument();
    expect(screen.queryByText(`Item ${max}`)).toBeNull();
    expect(boundedChildren(undefined)).toEqual([]);
    expect(boundedChildren(["a"])).toEqual(["a"]);
  });

  it("reads a tone outside the table as info, never as a crash", () => {
    expect(alertTone("warning")).toEqual({ lamp: "working", word: "Warning" });
    expect(alertTone("bogus")).toEqual({ lamp: "idle", word: "Info" });
    expect(alertTone("toString")).toEqual({ lamp: "idle", word: "Info" });
    expect(alertTone(undefined)).toEqual({ lamp: "idle", word: "Info" });
  });

  it("marks a multiple-choice ChoicePicker invalid through accessibilityRef while its check fails", async () => {
    const checks = [
      {
        condition: { "@call": "required", args: { value: { "@path": "/draft/picked" } } },
        message: "Pick one.",
      },
    ];
    const options = [
      { label: "Alpha", value: "alpha" },
      { label: "Beta", value: "beta" },
    ];
    const { container } = await drawSurface("invalid_choices", [
      { id: "root", component: "Column", children: ["many", "one"] },
      {
        id: "many",
        component: "ChoicePicker",
        label: "Many",
        variant: "multipleSelection",
        options,
        value: { "@path": "/draft/picked" },
        "@checks": checks,
      },
      {
        id: "one",
        component: "ChoicePicker",
        label: "One",
        variant: "mutuallyExclusive",
        options,
        value: { "@path": "/draft/picked" },
        "@checks": checks,
      },
    ]);
    await screen.findAllByText("Pick one.");
    expect(screen.getByRole("radiogroup")).toHaveAttribute("aria-invalid", "true");
    expect(container.querySelector("fieldset")).toHaveAttribute("aria-invalid", "true");
  });

  it("ChoicePicker writes a string list to /draft, one value when exclusive", async () => {
    const { mirror } = await drawSurface("choices", [
      { id: "root", component: "Column", children: ["many", "one"] },
      {
        id: "many",
        component: "ChoicePicker",
        label: "Labels",
        variant: "multipleSelection",
        options: [
          { label: "Urgent", value: "urgent" },
          { label: "Archive", value: "archive" },
        ],
        value: { "@path": "/draft/labels" },
      },
      {
        id: "one",
        component: "ChoicePicker",
        label: "Priority",
        variant: "mutuallyExclusive",
        options: [
          { label: "High", value: "high" },
          { label: "Low", value: "low" },
        ],
        value: { "@path": "/draft/priority" },
      },
    ]);
    const urgent = await screen.findByRole("checkbox", { name: "Urgent" });
    await act(async () => {
      fireEvent.click(urgent);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("checkbox", { name: "Archive" }));
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("radio", { name: "Low" }));
    });
    expect(mirror.draft("choices")).toEqual({ labels: ["urgent", "archive"], priority: ["low"] });
    expect(screen.getByRole("radio", { name: "Low" })).toHaveAttribute("aria-checked", "true");
  });

  it("INV-1 draws markdown Text with no image, link, HTML or script, and shows the URL as text", async () => {
    const markdown = [
      "![p](https://tracker.invalid/p.png)",
      "[go](https://evil.invalid)",
      "<img src=x>",
      "<a href=x>x</a>",
      "<script>alert('xss')</script>",
    ].join("\n\n");
    const { container } = await drawSurface(
      "markdown_text",
      [{ id: "root", component: "Text", markdown: true, text: { "@path": "/state/body" } }],
      { body: markdown },
    );
    await screen.findByTestId("bot-answer");
    for (const selector of ["img", "a", "script", "[href]", "[src]"]) {
      expect(container.querySelector(selector), selector).toBeNull();
    }
    expect(container).toHaveTextContent("https://evil.invalid");
    // The image is its alt text only: nothing fetches the tracker.
    expect(container).not.toHaveTextContent("tracker.invalid");
    expect(container).toHaveTextContent(/^p/);
  });
});
