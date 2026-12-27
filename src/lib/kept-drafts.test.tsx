import { act, render, screen } from "@testing-library/react";
import { type FocusEvent, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { dropDraft, leaveKeepingDrafts, purgeDrafts, takeDraft, useKeptDraft } from "./kept-drafts";

let show: (shown: boolean) => void;
function Editor({ name, always, device, onBlur }: Parameters<typeof Page>[0]) {
  const [text, setText] = useState("");
  useKeptDraft(() => (text === "" ? null : { key: name, text, device }), always);
  return (
    <input
      aria-label={name}
      value={text}
      onBlur={onBlur}
      onChange={(e) => setText(e.target.value)}
    />
  );
}
function Page(props: {
  name: string;
  always?: boolean;
  device?: boolean;
  onBlur?: (event: FocusEvent) => void;
}) {
  const [shown, setShown] = useState(true);
  show = setShown;
  return shown ? <Editor {...props} /> : null;
}
async function typed(name: string, text: string) {
  const field = screen.getByRole("textbox", { name });
  const { fireEvent } = await import("@testing-library/react");
  field.focus();
  fireEvent.change(field, { target: { value: text } });
}
const leave = () => act(() => leaveKeepingDrafts(() => show(false)));
const later = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("unsaved text", () => {
  it("is kept when the person is taken elsewhere, and given back once", async () => {
    render(<Page name="a" />);
    await typed("a", "Renewals slipped");
    leave();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(takeDraft("b")).toBeNull();
    expect(takeDraft("a")?.text).toBe("Renewals slipped");
    await later();
    expect(takeDraft("a")).toBeNull();
  });

  it("is not kept when the editor goes any other way, unless it asks to", async () => {
    render(<Page name="closed" />);
    await typed("closed", "never mind");
    act(() => show(false));
    expect(takeDraft("closed")).toBeNull();
    render(<Page name="stubborn" always />);
    await typed("stubborn", "but this");
    act(() => show(false));
    expect(takeDraft("stubborn")?.text).toBe("but this");
  });

  it("is not kept once it was saved, and a newer text is", async () => {
    render(<Page name="saved" />);
    await typed("saved", "one");
    leave();
    dropDraft("saved", "none of it");
    dropDraft("saved", "one");
    expect(takeDraft("saved")).toBeNull();
  });

  it("goes with the account and the drive it belongs to; this device's own stays", async () => {
    render(<Page name="theirs" />);
    await typed("theirs", "of a drive");
    leave();
    render(<Page name="here" device />);
    await typed("here", "of this device");
    leave();
    purgeDrafts();
    expect(takeDraft("theirs")).toBeNull();
    expect(takeDraft("here")?.text).toBe("of this device");
  });

  it("tells the field it leaves, while it is still there: what saves on blur saves", async () => {
    const onBlur = vi.fn((event: FocusEvent) => expect(event.target.isConnected).toBe(true));
    render(<Page name="blurred" onBlur={onBlur} />);
    await typed("blurred", "x");
    leave();
    expect(onBlur).toHaveBeenCalledTimes(1);
  });

  it("handles nested leaveKeepingDrafts calls without dropping drafts or nesting flushSync", async () => {
    render(<Page name="nested" />);
    await typed("nested", "kept across outer and room door");
    act(() =>
      leaveKeepingDrafts(() => {
        leaveKeepingDrafts(() => show(false));
      }),
    );
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(takeDraft("nested")?.text).toBe("kept across outer and room door");
  });
});
