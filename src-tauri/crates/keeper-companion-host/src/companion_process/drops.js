// Files the person drops on the page (AA/AD-1): WebKitGTK tells a page of them
// as an address with no file in it, which T3 Code takes for no file at all.
// keeper says that a drag from another program holds files, and gives them once
// they were dropped (`companion_process/drops.rs`). This runs in keeper's own
// script world, top frame only: the page can call none of it. Where WebKit
// gives the files itself, nothing here acts.
(() => {
  let names = null;
  let dropped = null;
  const ours = (event) =>
    event.isTrusted && names !== null && !event.dataTransfer?.types.includes("Files");
  const tell = (type, on, { at, relatedTarget }, files) => {
    const dataTransfer = new DataTransfer();
    for (const file of files) dataTransfer.items.add(file);
    const init = { ...at, relatedTarget, dataTransfer };
    // Whether the page takes it: it stops what a browser would do.
    return !on.dispatchEvent(
      new DragEvent(type, { ...init, bubbles: true, cancelable: true, composed: true }),
    );
  };
  const where = ({ clientX, clientY, screenX, screenY, relatedTarget }) => ({
    at: { clientX, clientY, screenX, screenY },
    relatedTarget,
  });
  // Files by their names alone: a page sees no more of them before the drop.
  const promised = () => names.map((name) => new File([], name));
  for (const type of ["dragenter", "dragover", "dragleave"]) {
    const over = (event) => {
      if (!ours(event)) return;
      event.stopImmediatePropagation();
      event.preventDefault();
      const taken = tell(type, event.target, where(event), promised());
      event.dataTransfer.dropEffect = taken ? "copy" : "none";
    };
    addEventListener(type, over, true);
  }
  const drop = (event) => {
    if (!ours(event)) return;
    event.stopImmediatePropagation();
    event.preventDefault();
    dropped = { on: event.target, ...where(event) };
  };
  addEventListener("drop", drop, true);
  globalThis.keeperDrag = (list) => {
    names = list;
  };
  globalThis.keeperDropped = () => String(dropped !== null);
  globalThis.keeperDrop = (files) => {
    const { on, ...at } = dropped;
    dropped = null;
    names = null;
    const made = files.map(({ name, type, data }) => {
      const bytes = Uint8Array.from(atob(data), (one) => one.charCodeAt(0));
      return new File([bytes], name, { type });
    });
    if (made.length > 0) tell("drop", on, at, made);
    else tell("dragleave", on, at, []);
  };
})();
