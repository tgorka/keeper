import { act, fireEvent, render, within } from "@testing-library/react";
import axe from "axe-core";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ShareSelection, type ViewPairing, type ViewPort } from "./share-selection";

const a = { entry_id: "01J00000000000000000000001", revision: "1" };
const b = { entry_id: "01J00000000000000000000002", revision: "9" };
const c = { entry_id: "01J00000000000000000000003", revision: "3" };
const rows = [
  { id: "a", label: "North" },
  { id: "b", label: "South" },
  { id: "c", label: "West" },
  { id: "draft", label: "Unpublished" },
];
const device = crypto.randomUUID();

function mount(owner = document) {
  const container = owner.body.appendChild(owner.createElement("div"));
  const onPort = vi.fn<ViewPairing["onPort"]>();
  const onHighlight = vi.fn();
  const pairing: ViewPairing = {
    target: { pair: crypto.randomUUID(), window: crypto.randomUUID(), device, surface: "notes" },
    domainLabel: "Example domain",
    recipient: "Test reader",
    deviceLabel: "Sample laptop",
    expires_at_ms: Date.now() + 60_000,
    refs: new Map([
      ["a", a],
      ["b", b],
      ["c", c],
    ]),
    onPort,
  };
  function element(options: Partial<ViewPairing> = {}, visible = rows) {
    return (
      <StrictMode>
        <ShareSelection
          surface="notes"
          pairing={{ ...pairing, ...options }}
          rows={visible}
          onHighlight={onHighlight}
        />
      </StrictMode>
    );
  }
  const view = render(element(), { container, baseElement: container });
  const ui = within(container);
  const check = (name: string) => fireEvent.click(ui.getByRole("checkbox", { name }));
  function share(allow = true) {
    check("South");
    check("North");
    if (allow) check("Allow highlighting");
    expect(onPort).not.toHaveBeenCalled();
    fireEvent.click(ui.getByRole("button", { name: "Share selection" }));
    const port = onPort.mock.lastCall?.[0];
    if (!port) throw new Error("No port");
    return port;
  }
  return { ...view, ui, check, share, pairing, onPort, onHighlight, element };
}

function read(port: ViewPort) {
  const snapshot = port.read(null);
  if (snapshot.status !== "ready") throw new Error(snapshot.status);
  return snapshot;
}
function intent(revision: string) {
  return {
    revision,
    entry_id: b.entry_id,
    request_id: crypto.randomUUID(),
    expires_at_ms: Date.now() + 12_000,
  };
}

afterEach(() => vi.useRealTimers());

describe("ShareSelection", () => {
  it("explains the grant, offers only mapped rows and defaults to selection alone", async () => {
    const { ui, container, share, pairing } = mount();
    expect(ui.getByText(pairing.domainLabel)).toBeVisible();
    expect(ui.getByText(pairing.recipient)).toBeVisible();
    expect(ui.getByText(pairing.deviceLabel)).toBeVisible();
    expect(ui.getByText(/Expires/)).toHaveTextContent(
      new Date(pairing.expires_at_ms).toLocaleString(),
    );
    const scope = ui.getByText(/stable file IDs/);
    expect(scope).toHaveTextContent(/selection revision, expiry and target/);
    expect(scope).toHaveTextContent(
      /retrieve and cite approved synchronized content and approved memories/,
    );
    expect(scope).toHaveTextContent(/Drafts and desktop contents stay private/);
    expect(ui.getByRole("checkbox", { name: "Allow highlighting" })).not.toBeChecked();
    expect(ui.queryByText("Unpublished")).toBeNull();
    const port = share(false);
    expect(Object.keys(port).sort()).toEqual(["disconnect", "present", "read"]);
    const selection = read(port);
    expect(selection.items).toStrictEqual([b, a]);
    expect(port.present(selection.target, intent(selection.revision))).toStrictEqual({
      status: "declined",
    });
    expect(ui.getByRole("status")).toHaveTextContent("Sharing Notes selection");
    expect(ui.getByRole("checkbox", { name: "Allow highlighting" })).toBeDisabled();
    const result = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
    expect(result.violations.map((issue) => issue.id)).toStrictEqual([]);
  });

  it("commits the highlight in the addressed window before ack, and revokes both the effect and evidence", async () => {
    const frame = render(<iframe title="Other window" />).getByTitle("Other window");
    if (!(frame instanceof HTMLIFrameElement) || !frame.contentDocument)
      throw new Error("No second document");
    const left = mount();
    const right = mount(frame.contentDocument);
    const one = left.share();
    const two = right.share();
    const original = read(one);
    const other = read(two);
    const req = intent(original.revision);
    act(() => {
      expect(two.present(original.target, req)).toStrictEqual({ status: "declined" });
      const ack = one.present(original.target, req);
      expect(ack.status).toBe("highlighted");
      expect(left.ui.getByText("Highlighted South")).toBeVisible();
      expect(one.present(original.target, req)).toStrictEqual(ack);
    });
    expect(left.onHighlight).toHaveBeenCalledExactlyOnceWith("b");
    expect(right.onHighlight).not.toHaveBeenCalled();
    expect(right.ui.queryByText(/Highlighted/)).toBeNull();
    const compare = Promise.resolve().then(() => one.read(original.revision));
    left.check("South");
    left.check("West");
    await expect(compare).resolves.toStrictEqual({ status: "stale" });
    expect(one.present(original.target, req)).toStrictEqual({ status: "stale" });
    expect(read(one).items).toStrictEqual([a, c]);
    expect(left.onHighlight).toHaveBeenLastCalledWith(null);
    expect(left.ui.queryByText(/Highlighted/)).toBeNull();
    fireEvent.click(left.ui.getByRole("button", { name: "Stop sharing" }));
    expect(left.onPort).toHaveBeenLastCalledWith(null);
    expect(one.read(null)).toStrictEqual({ status: "closed" });
    expect(read(two)).toStrictEqual(other);
    right.unmount();
    expect(two.read(other.revision)).toStrictEqual({ status: "closed" });
    expect(right.onPort).toHaveBeenLastCalledWith(null);
  });

  it("requires a named domain and closes a grant if its domain changes", () => {
    const host = mount();
    const port = host.share();
    host.rerender(host.element({ domainLabel: "Another domain" }));
    expect(port.read(null)).toStrictEqual({ status: "closed" });
    expect(host.onPort).toHaveBeenLastCalledWith(null);
    host.rerender(
      host.element({
        target: { ...host.pairing.target, pair: crypto.randomUUID() },
        domainLabel: "  ",
      }),
    );
    expect(host.ui.queryByRole("button", { name: "Share selection" })).toBeNull();
  });

  it("rotates for eligibility changes, never auto-pins a replacement and refuses retargeting", () => {
    const host = mount();
    const port = host.share();
    const before = read(port);
    host.rerender(host.element({}, rows.slice(0, 2)));
    expect(port.read(before.revision)).toStrictEqual({ status: "stale" });
    const selected = read(port);
    expect(selected.items).toEqual([b, a]);
    const changed = new Map(host.pairing.refs).set("b", { ...b, revision: "10" });
    host.rerender(host.element({ refs: changed }));
    expect(port.read(selected.revision)).toStrictEqual({ status: "stale" });
    expect(read(port).items).toEqual([a]);
    host.rerender(host.element());
    expect(read(port).items).toEqual([a]);
    host.rerender(host.element({ target: { ...before.target, window: crypto.randomUUID() } }));
    expect(port.read(null)).toStrictEqual({ status: "closed" });
    expect(host.ui.queryByRole("button", { name: "Share selection" })).toBeNull();
  });

  it("expires the port and label on the original deadline after rollback before consent", () => {
    vi.useFakeTimers();
    const host = mount();
    vi.advanceTimersByTime(10_000);
    vi.setSystemTime(Date.now() - 5_000);
    const port = host.share();
    const { target, revision } = read(port);
    const request = intent(revision);

    act(() => {
      vi.advanceTimersByTime(49_999);
    });
    expect(port.present(target, request)).toStrictEqual({ status: "expired" });
    expect(port.read(revision).status).toBe("ready");
    expect(host.ui.getByRole("status")).toHaveTextContent("Sharing Notes selection");

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(host.ui.getByRole("status")).toHaveTextContent("Pairing expired.");
    expect(host.onPort).toHaveBeenLastCalledWith(null);
    expect(port.read(revision)).toStrictEqual({ status: "expired" });
    expect(port.present(target, request)).toStrictEqual({ status: "expired" });
  });

  it.each([
    "host",
    "prop",
    "offline",
    "pagehide",
    "expiry",
  ])("retires a port after %s and requires a fresh pair", (source) => {
    vi.useFakeTimers();
    const host = mount();
    const port = host.share();
    const { target, revision } = read(port);
    const req = intent(revision);
    act(() => {
      expect(port.present(target, req).status).toBe("highlighted");
    });
    act(() => {
      if (source === "host") port.disconnect();
      else if (source === "prop") host.rerender(host.element({ online: false }));
      else if (source === "expiry") vi.advanceTimersByTime(60_000);
      else window.dispatchEvent(new Event(source));
    });
    host.rerender(host.element({ online: true }));
    const status = source === "expiry" ? "expired" : source === "pagehide" ? "closed" : "offline";
    expect(port.read(null)).toStrictEqual({ status });
    expect(port.present(target, req)).toStrictEqual({ status });
    expect(host.onPort).toHaveBeenLastCalledWith(null);
    expect(host.ui.queryByText(/Highlighted/)).toBeNull();
    expect(host.ui.queryByRole("button")).toBeNull();
    host.rerender(
      host.element({
        target: { ...target, pair: crypto.randomUUID() },
        expires_at_ms: Date.now() + 60_000,
      }),
    );
    expect(host.ui.getByRole("checkbox", { name: "South" })).not.toBeChecked();
    expect(host.ui.getByRole("checkbox", { name: "Allow highlighting" })).not.toBeChecked();
    expect(host.onPort).toHaveBeenCalledTimes(2);
  });
});
