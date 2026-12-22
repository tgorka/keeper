/** The line beside a settings file (E04-REQ-13, E04-REQ-14): who publishes, and what is asked. */
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { EditedFile, SettingsPublicationVm } from "@/lib/ipc/client";
import { settingsPublication, settingsPublish } from "@/lib/ipc/client";
import { PUBLICATION_POLL_MS, useSettingsPublication } from "./use-settings-publication";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  settingsPublication: vi.fn(),
  settingsPublish: vi.fn(),
}));

const ask = vi.mocked(settingsPublication);
const publish = vi.mocked(settingsPublish);

const FILE: EditedFile = { profileId: "files-1", subpath: "settings/crew-card.toml" };
const vm = (
  state: SettingsPublicationVm["state"],
  sentence: string = state,
): SettingsPublicationVm => ({ state, sentence, again: false });

type Props = { file: EditedFile | null; text: string; name?: string };
const mount = (props: Props) =>
  renderHook(({ file, text, name }: Props) => useSettingsPublication(file, text, name), {
    initialProps: props,
  });

beforeEach(() => {
  ask.mockReset().mockResolvedValue(null);
  publish.mockReset().mockResolvedValue(vm("published"));
});
afterEach(() => {
  vi.useRealTimers();
});

describe("useSettingsPublication", () => {
  it("only asks when a file opens, changes or is renamed, and never for none", async () => {
    ask.mockResolvedValue(vm("notPublished"));
    const hook = mount({ file: null, text: "" });
    expect(ask).not.toHaveBeenCalled();
    hook.rerender({ file: FILE, text: "a" });
    await waitFor(() => expect(hook.result.current.publication).toEqual(vm("notPublished")));
    expect(ask).toHaveBeenCalledExactlyOnceWith(FILE, "a");
    hook.rerender({ file: { ...FILE }, text: "a" });
    expect(ask).toHaveBeenCalledTimes(1);
    hook.rerender({ file: FILE, text: "b" });
    hook.rerender({ file: FILE, text: "b", name: "other.toml" });
    expect(ask).toHaveBeenCalledTimes(3);
    hook.rerender({ file: null, text: "" });
    expect(hook.result.current.publication).toBeNull();
    expect(publish).not.toHaveBeenCalled();
  });

  it("publishes the text saved, once, and shows the answer over an older one", async () => {
    let older: (value: SettingsPublicationVm) => void = () => {};
    ask.mockReturnValueOnce(
      new Promise((resolve) => {
        older = resolve;
      }),
    );
    const hook = mount({ file: FILE, text: "a" });
    await act(async () => {
      const saved = hook.result.current.saved(FILE, "b");
      hook.rerender({ file: FILE, text: "b" });
      await saved;
    });
    await act(async () => older(vm("notPublished", "late")));
    expect(publish).toHaveBeenCalledExactlyOnceWith(FILE, "b");
    expect(ask).toHaveBeenCalledTimes(1);
    expect(hook.result.current.publication).toEqual(vm("published"));
  });

  it("asks on while the document waits, and stops once it is refused", async () => {
    vi.useFakeTimers();
    publish.mockResolvedValue(vm("waiting"));
    const hook = mount({ file: FILE, text: "a" });
    await act(async () => hook.result.current.saved(FILE, "a"));
    ask.mockClear().mockResolvedValueOnce(vm("waiting")).mockResolvedValue(vm("notPublished"));
    for (let n = 0; n < 5; n += 1) {
      await act(async () => vi.advanceTimersByTimeAsync(PUBLICATION_POLL_MS));
    }
    expect(ask).toHaveBeenCalledTimes(2);
    expect(hook.result.current.publication).toEqual(vm("notPublished"));
    expect(publish).toHaveBeenCalledTimes(1);
  });

  it("says a document it could not hand over is not published", async () => {
    publish.mockRejectedValue({ message: "The background service did not answer." });
    const hook = mount({ file: FILE, text: "a" });
    await act(async () => hook.result.current.saved(FILE, "a"));
    expect(hook.result.current.publication).toEqual({
      state: "notPublished",
      sentence: "Not published. The background service did not answer.",
      again: true,
    });
  });
});
