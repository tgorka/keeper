import { describe, expect, it, vi } from "vitest";
import { type Intent, PairedView, type Ref, type Target } from "./paired-view";

const now = 1_800_000_000_000;
const first = { entry_id: "01J00000000000000000000001", revision: "13" };
const second = { entry_id: "01J00000000000000000000002", revision: "5" };
const target: Target = {
  pair: crypto.randomUUID(),
  device: crypto.randomUUID(),
  window: crypto.randomUUID(),
  surface: "notes",
};
const options = {
  target,
  allowed: [first, second],
  expires_at_ms: now + 60_000,
  clock: () => now,
  highlight: () => true,
};

function ready(view: PairedView) {
  const reply = view.read(null);
  if (reply.status !== "ready") throw new Error(reply.status);
  return reply;
}

function intent(view: PairedView): Intent {
  return {
    request_id: crypto.randomUUID(),
    revision: ready(view).revision,
    entry_id: first.entry_id,
    expires_at_ms: now + 10_000,
  };
}

describe("PairedView", () => {
  it("requires consent and copies admission, pins, callback arguments and receipts", () => {
    const route = { ...target };
    const ref = { ...first };
    const view = new PairedView({
      ...options,
      target: route,
      allowed: [ref, second],
      highlight: (item) => {
        item.revision = "77";
        return true;
      },
    });
    view.update([first]);
    expect(view.read(null)).toStrictEqual({ status: "declined" });
    ref.revision = "77";
    route.device = crypto.randomUUID();
    const selected = [{ ...second }, { ...first }];
    view.share(selected, true);
    selected.reverse()[0].revision = "77";
    const result = ready(view);
    const request = intent(view);
    const receipt = view.present(target, request);
    if (receipt.status !== "highlighted") throw new Error(receipt.status);
    receipt.target.device = route.device;
    result.target.device = route.device;
    result.items[0].revision = "77";
    expect(view.present(target, request)).toStrictEqual({
      status: "highlighted",
      target,
      revision: result.revision,
      request_id: request.request_id,
      entry_id: first.entry_id,
    });
    expect(view.read(result.revision)).toStrictEqual({
      status: "ready",
      revision: result.revision,
      target,
      items: [second, first],
      expires_at_ms: options.expires_at_ms,
    });
    view.update([]);
    expect(view.read(result.revision)).toStrictEqual({ status: "stale" });
    expect(ready(view).items).toEqual([]);
  });

  it("refuses malformed, duplicate and unapproved selections including a changed revision", () => {
    const extra = { ...first, label: "private" };
    for (const items of [
      [first, first],
      [extra],
      [{ ...first, revision: "14" }],
      [{ ...first, entry_id: "draft" }],
      [{ ...first, revision: "1.0" }],
    ]) {
      const view = new PairedView(options);
      view.share([first], true);
      view.update(items);
      expect(view.read(null)).toStrictEqual({ status: "declined" });
    }
    const many = Array.from({ length: 17 }, (_, i) => ({
      entry_id: String(i).padStart(26, "0"),
      revision: "1",
    }));
    const view = new PairedView({ ...options, allowed: many });
    view.share(many.slice(0, 16), false);
    expect(ready(view).items).toHaveLength(16);
    view.update(many);
    expect(view.read(null)).toStrictEqual({ status: "declined" });
    for (const bad of [
      { ...target, pair: "x" },
      { ...target, device: "A0000000-0000-4000-8000-000000000000" },
      { ...target, window: "00000000-0000-0000-0000-000000000000" },
    ]) {
      const denied = new PairedView({ ...options, target: bad });
      denied.share([], false);
      expect(denied.read(null)).toStrictEqual({ status: "declined" });
    }
  });

  it("requires the exact route, permission, deadline, current revision and intent shape", () => {
    const highlight = vi.fn(() => true);
    const view = new PairedView({ ...options, highlight });
    view.share([first], false);
    expect(view.present(target, intent(view))).toStrictEqual({ status: "declined" });
    view.share([first], true);
    const req = intent(view);
    for (const bad of [
      { ...target, pair: crypto.randomUUID() },
      { ...target, device: crypto.randomUUID() },
      { ...target, window: crypto.randomUUID() },
      { ...target, surface: "atlas" as const },
      { ...target, action: "edit" },
    ]) {
      expect(view.present(bad, req)).toStrictEqual({ status: "declined" });
    }
    for (const bad of [
      { ...intent(view), entry_id: second.entry_id },
      { ...req, action: "open" },
      { ...req, request_id: "x" },
      { ...intent(view), expires_at_ms: now + 45_000 },
      { ...req, expires_at_ms: Number.NaN },
    ]) {
      expect(view.present(target, bad)).toStrictEqual({ status: "declined" });
    }
    const expired = { ...intent(view), expires_at_ms: now };
    expect(view.present(target, expired)).toStrictEqual({
      status: "expired",
    });
    expect(view.present(target, { ...expired, expires_at_ms: now + 1000 })).toStrictEqual({
      status: "declined",
    });
    view.update([first]);
    expect(view.present(target, req)).toStrictEqual({ status: "stale" });
    expect(highlight).not.toHaveBeenCalled();
  });

  it("reserves request ids, acknowledges only an accepted highlight and never evicts into reuse", () => {
    const highlight = vi.fn((_ref: Ref) => true);
    const view = new PairedView({ ...options, highlight });
    view.share([first, second], true);
    const request = intent(view);
    const receipt = view.present(target, request);
    expect(receipt.status).toBe("highlighted");
    expect(view.present(target, { ...request })).toStrictEqual(receipt);
    for (const changed of [
      { entry_id: second.entry_id },
      { expires_at_ms: request.expires_at_ms - 1 },
      { revision: crypto.randomUUID() },
    ]) {
      expect(view.present(target, { ...request, ...changed })).toStrictEqual({
        status: "declined",
      });
    }
    expect(highlight).toHaveBeenCalledExactlyOnceWith(first);
    highlight.mockReturnValueOnce(false).mockImplementationOnce(() => {
      throw new Error("refused");
    });
    for (let i = 0; i < 2; i++) {
      const declined = intent(view);
      expect(view.present(target, declined)).toStrictEqual({ status: "declined" });
      expect(view.present(target, declined)).toStrictEqual({ status: "declined" });
    }
    expect(highlight).toHaveBeenCalledTimes(3);
    for (let i = 3; i < 256; i++)
      expect(view.present(target, intent(view)).status).toBe("highlighted");
    expect(view.present(target, intent(view))).toStrictEqual({ status: "declined" });
    expect(view.present(target, request)).toStrictEqual(receipt);
    expect(highlight).toHaveBeenCalledTimes(256);
  });

  it("rechecks authority after the recipient callback", () => {
    const view: PairedView = new PairedView({
      ...options,
      highlight: () => {
        view.disconnect();
        return true;
      },
    });
    view.share([first], true);
    expect(view.present(target, intent(view))).toStrictEqual({ status: "offline" });
  });

  it.each([
    ["stop", "closed"],
    ["close", "closed"],
    ["disconnect", "offline"],
  ] as const)("makes %s permanent even for replay", (method, status) => {
    const highlight = vi.fn(() => true);
    const view = new PairedView({ ...options, highlight });
    view.share([first], true);
    const request = intent(view);
    expect(view.present(target, request).status).toBe("highlighted");
    view[method]();
    view.share([first], true);
    view.update([second]);
    expect(view.read(null)).toStrictEqual({ status });
    expect(view.present(target, request)).toStrictEqual({ status });
    expect(highlight).toHaveBeenCalledTimes(1);
  });

  it("expires despite a wall-clock rollback", () => {
    const monotonic = vi.spyOn(performance, "now").mockReturnValue(50);
    try {
      let wall = now;
      const view = new PairedView({ ...options, clock: () => wall });
      view.share([first], true);
      const request = intent(view);
      wall -= 60_000;
      monotonic.mockReturnValue(60_050);
      expect(view.present(target, request)).toStrictEqual({ status: "expired" });
      expect(view.read(null)).toStrictEqual({ status: "expired" });
    } finally {
      monotonic.mockRestore();
    }
  });
});
