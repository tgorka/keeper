import { act, fireEvent, render, within } from "@testing-library/react";
import axe from "axe-core";
import { describe, expect, it } from "vitest";
import type { ViewPairing, ViewPort } from "@/components/context-view/share-selection";
import type { Ref, Target } from "@/lib/context-view/paired-view";
import { AtlasMap } from "./atlas-map";

const places = [
  { id: "bay", label: "Glass Bay", latitude: 12.3, longitude: 20.1 },
  { id: "cape", label: "Reed Cape", latitude: 12.1, longitude: 20.4 },
  { id: "hill", label: "Ash Hill", latitude: 12.2, longitude: 20.7 },
  { id: "draft", label: "Local draft", latitude: 12.2, longitude: 20.6 },
];
const land = [
  {
    id: "island",
    outline: [
      { latitude: 12, longitude: 20 },
      { latitude: 12.4, longitude: 20 },
      { latitude: 12.2, longitude: 20.8 },
      { latitude: 12, longitude: 20.4 },
    ],
  },
];
const bay = { entry_id: "01J00000000000000000000001", revision: "7" };
const cape = { entry_id: "01J00000000000000000000002", revision: "9" };
const hill = { entry_id: "01J00000000000000000000003", revision: "2" };
const refs = new Map([
  ["bay", bay],
  ["cape", cape],
  ["hill", hill],
]);
const now = 1_800_000_000_000;
const device = crypto.randomUUID();

function mount(owner = document) {
  const target: Target = {
    pair: crypto.randomUUID(),
    window: crypto.randomUUID(),
    device,
    surface: "atlas",
  };
  let port: ViewPort | null = null;
  const pairing: ViewPairing = {
    target,
    recipient: "Sample reader",
    domainLabel: "Personal",
    deviceLabel: "Test laptop",
    expires_at_ms: now + 60_000,
    clock: () => now,
    refs,
    onPort: (next) => {
      port = next;
    },
  };
  const container = owner.body.appendChild(owner.createElement("div"));
  const view = render(<AtlasMap places={places} land={land} pairing={pairing} />, {
    container,
    baseElement: container,
  });
  const ui = within(container);
  const button = (name: string) => ui.getByRole("button", { name });
  const check = (name: string) => fireEvent.click(ui.getByRole("checkbox", { name }));
  function choose(name: string) {
    fireEvent.click(button(name));
    check(name);
  }
  function share(allow = true) {
    choose("Glass Bay");
    choose("Reed Cape");
    if (allow) check("Allow highlighting");
    expect(port).toBeNull();
    fireEvent.click(button("Share selection"));
    if (!port) throw new Error("Expected an explicitly shared port");
    return port;
  }
  return { ...view, ui, pairing, target, button, check, share, current: () => port };
}

function read(port: ViewPort) {
  const result = port.read(null);
  if (result.status !== "ready") throw new Error(result.status);
  return result;
}

function intent(revision: string, ref: Ref) {
  return {
    request_id: crypto.randomUUID(),
    revision,
    entry_id: ref.entry_id,
    expires_at_ms: now + 10_000,
  };
}

describe("Keeper Atlas", () => {
  it("zooms the geographic sheet between 1× and 4× with keyboard-focusable named pins", () => {
    const map = mount();
    const sheet = map.ui.getByLabelText("Atlas places");
    expect(sheet).toHaveAttribute("width", "720");
    expect(map.ui.getByText("20.400°")).toBeInTheDocument();
    expect(map.ui.getByText("12.200°")).toBeInTheDocument();
    expect(map.button("Zoom out")).toBeDisabled();
    const pin = map.button("Glass Bay");
    pin.focus();
    expect(pin).toHaveFocus();
    expect(pin).toHaveAccessibleDescription("Glass Bay (12.3°, 20.1°)");
    for (let i = 0; i < 3; i++) fireEvent.click(map.button("Zoom in"));
    expect(map.button("Zoom in")).toBeDisabled();
    expect(sheet).toHaveAttribute("width", "2880");
    expect(sheet).toHaveAttribute("height", "1440");
    expect(map.current()).toBeNull();
  });

  it("shares only checked synchronized places and revokes the old revision when a pin changes", () => {
    const map = mount();
    expect(map.ui.queryByText("Local draft")).toBeNull();
    expect(map.ui.getByText("Sample reader")).toBeVisible();
    expect(map.ui.getByText("Personal")).toBeVisible();
    expect(map.ui.getByText("Test laptop")).toBeVisible();
    expect(map.ui.getByRole("checkbox", { name: "Allow highlighting" })).not.toBeChecked();
    const port = map.share(false);
    const before = read(port);
    expect(before.items).toStrictEqual([bay, cape]);
    expect(before.target).toStrictEqual(map.target);
    expect(port.present(map.target, intent(before.revision, bay))).toEqual({ status: "declined" });
    expect(map.button("Ash Hill")).toBeDisabled();

    fireEvent.click(map.button("Glass Bay"));
    expect(port.read(before.revision)).toStrictEqual({ status: "stale" });
    expect(read(port).items).toEqual([cape]);
    fireEvent.click(map.button("Ash Hill"));
    expect(read(port).items).toEqual([cape]);
    map.check("Ash Hill");
    expect(read(port).items).toStrictEqual([cape, hill]);
    expect(map.button("Reed Cape")).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(map.button("Stop sharing"));
    expect(port.read(null)).toStrictEqual({ status: "closed" });
    expect(map.current()).toBeNull();
  });

  it("highlights exactly the addressed pin across independent windows without moving either map", () => {
    const frame = render(<iframe title="Second window" />).getByTitle("Second window");
    if (!(frame instanceof HTMLIFrameElement) || !frame.contentDocument)
      throw new Error("No frame");
    const first = mount();
    const second = mount(frame.contentDocument);
    expect(frame.contentWindow).not.toBe(window);
    const a = first.share();
    const b = second.share();
    const selection = read(a);
    const other = read(b);
    fireEvent.click(first.button("Zoom in"));
    fireEvent.click(first.button("Zoom in"));
    fireEvent.click(first.button("Zoom out"));
    const viewport = first.ui.getByRole("group", { name: "Place map" });
    viewport.scrollLeft = 184;
    viewport.scrollTop = 63;
    const request = intent(selection.revision, cape);
    const receipt = {
      status: "highlighted",
      target: first.target,
      revision: selection.revision,
      request_id: request.request_id,
      entry_id: cape.entry_id,
    };
    act(() => {
      expect(b.present(first.target, request)).toStrictEqual({ status: "declined" });
      expect(a.present({ ...first.target, window: second.target.window }, request)).toStrictEqual({
        status: "declined",
      });
      expect(a.present(first.target, request)).toStrictEqual(receipt);
    });
    expect(first.button("Reed Cape")).toHaveAttribute("aria-current", "location");
    expect(first.button("Glass Bay")).not.toHaveAttribute("aria-current");
    expect(first.ui.getByText("Highlighted Reed Cape")).toBeVisible();
    expect(second.ui.queryByText(/Highlighted/)).toBeNull();
    expect(second.button("Reed Cape")).not.toHaveAttribute("aria-current");

    act(() => {
      expect(a.present(first.target, intent(selection.revision, bay)).status).toBe("highlighted");
      expect(a.present(first.target, request)).toStrictEqual(receipt);
    });
    expect(first.button("Glass Bay")).toHaveAttribute("aria-current", "location");
    expect(first.button("Reed Cape")).not.toHaveAttribute("aria-current");
    expect(first.button("Glass Bay")).toHaveAttribute("aria-pressed", "true");
    expect(first.button("Reed Cape")).toHaveAttribute("aria-pressed", "true");
    expect(second.ui.queryByRole("button", { current: "location" })).toBeNull();
    expect(first.ui.getByLabelText("Map zoom")).toHaveTextContent("2×");
    expect(second.ui.getByLabelText("Map zoom")).toHaveTextContent("1×");
    expect(viewport.scrollLeft).toBe(184);
    expect(viewport.scrollTop).toBe(63);
    expect(read(a)).toStrictEqual(selection);
    expect(read(b)).toStrictEqual(other);

    first.unmount();
    expect(a.present(first.target, request)).toStrictEqual({ status: "closed" });
    expect(read(b)).toStrictEqual(other);
  });

  it("withdraws a changed mapping and clears its marker without following the replacement", () => {
    const map = mount();
    const port = map.share();
    const { revision } = read(port);
    const request = intent(revision, bay);
    act(() => {
      expect(port.present(map.target, request).status).toBe("highlighted");
    });
    const changed = new Map(refs).set("bay", { ...bay, revision: "8" });
    map.rerender(
      <AtlasMap places={places} land={land} pairing={{ ...map.pairing, refs: changed }} />,
    );
    expect(port.present(map.target, request)).toStrictEqual({ status: "stale" });
    expect(read(port).items).toStrictEqual([cape]);
    expect(map.ui.queryByText("Highlighted Glass Bay")).toBeNull();
    expect(map.ui.queryByRole("checkbox", { name: "Glass Bay" })).toBeNull();
    expect(map.ui.queryByRole("button", { name: "Glass Bay" })).toBeNull();
    expect(map.button("Ash Hill")).toBeEnabled();
  });

  it("drops ambiguous and invalid pins without restoring prior consent when they reappear", () => {
    const map = mount();
    const port = map.share();
    const { revision } = read(port);
    const ambiguous = [
      { ...places[0], label: "Duplicate" },
      ...places.slice(0, 2),
      { id: "hill", label: "Out of bounds", latitude: 91, longitude: 20 },
    ];
    map.rerender(<AtlasMap places={ambiguous} land={land} pairing={map.pairing} />);
    expect(map.ui.queryByRole("button", { name: "Duplicate" })).toBeNull();
    expect(map.ui.queryByRole("button", { name: "Glass Bay" })).toBeNull();
    expect(map.ui.queryByRole("button", { name: "Out of bounds" })).toBeNull();
    expect(port.read(revision)).toStrictEqual({ status: "stale" });
    map.rerender(<AtlasMap places={places} land={land} pairing={map.pairing} />);
    expect(map.button("Glass Bay")).toHaveAttribute("aria-pressed", "false");
    expect(read(port).items).toStrictEqual([cape]);
    expect(port.present(map.target, intent(read(port).revision, bay))).toStrictEqual({
      status: "declined",
    });
  });

  it("clears the addressed pin on disconnect and refuses late delivery after reconnect", () => {
    const map = mount();
    const port = map.share();
    const request = intent(read(port).revision, cape);
    act(() => {
      expect(port.present(map.target, request).status).toBe("highlighted");
    });
    expect(map.button("Reed Cape")).toHaveAttribute("aria-current", "location");
    act(() => port.disconnect());
    map.rerender(
      <AtlasMap places={places} land={land} pairing={{ ...map.pairing, online: true }} />,
    );
    expect(port.present(map.target, request)).toStrictEqual({ status: "offline" });
    expect(map.ui.queryByRole("button", { current: "location" })).toBeNull();
    expect(map.current()).toBeNull();
  });

  it("has labeled, accessible map and sharing controls", async () => {
    const map = mount();
    map.share();
    const result = await axe.run(map.container, {
      rules: { "color-contrast": { enabled: false } },
    });
    expect(result.violations.map((issue) => issue.id)).toEqual([]);
  });
});
