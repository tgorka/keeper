// What the person did in the companion window's page (CO/AD-8, E01-REQ-13),
// for keeper alone: this runs in a script world of its own at document start,
// top frame only, where the page's scripts reach nothing of it.
//
// It keeps the last real click in this document (never one a script made, nor
// one inside a frame) with the link it was on, and the last address this
// window itself set out for. `companion_process/clicks.rs` reads both when the
// page asks for a web address elsewhere.
(() => {
  let count = 0;
  let click = null;
  let left = null;
  const note = (event) => {
    if (!event.isTrusted) return;
    let href = null;
    for (const node of event.composedPath()) {
      if (node instanceof HTMLAnchorElement || node instanceof HTMLAreaElement) {
        href = node.href || null;
        break;
      }
    }
    count += 1;
    click = { id: `${performance.timeOrigin}:${count}`, at: performance.now(), href };
  };
  addEventListener("click", note, true);
  addEventListener("auxclick", note, true);
  // The person went into a frame, or away: what they do there is not theirs here.
  addEventListener("blur", (event) => {
    if (event.target === window) click = null;
  });
  if (typeof navigation === "object" && navigation) {
    navigation.addEventListener("navigate", (event) => {
      left = { url: event.destination.url, at: performance.now() };
    });
  }
  globalThis.keeperSeen = () => {
    const now = performance.now();
    return JSON.stringify({
      click: click && { id: click.id, ago_ms: Math.round(now - click.at), href: click.href },
      left: left && { url: left.url, ago_ms: Math.round(now - left.at) },
      frames: window.length,
    });
  };
})();
