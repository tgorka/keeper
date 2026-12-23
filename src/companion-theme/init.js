// keeper's look in the companion window (CO/AD-9, E01-REQ-14): the companion
// window's document-start script, top frame only. The shell
// (`companion_process/theme.rs`) replaces the two placeholders with JSON: the
// window's origin and `keeper-theme.json`.
//
// On that origin alone it stores keeper's theme among the person's own themes
// in T3 Code's client storage and picks it with the appearance following the
// system. What it wrote is kept beside it, so that a theme with keeper's id
// that is not what keeper wrote (the person edited it, or made it) is left as
// it is, and so is a list it cannot read. T3 Code adopts the server's default
// theme once per change and records that under `t3code:default-theme-applied…`;
// right after such a record keeper's theme is picked again and the client is
// told through a `storage` event, which it reloads its theme on.
//
// It also folds T3 Code's thread list, once: the window stands beside keeper,
// whose map has the conversations, and folded it leaves the room in which T3
// Code docks a conversation's details (lineage, servers, git) beside it. Only
// where the client has kept nothing of the list yet; the record of it is
// keeper's own, so whatever the person does with the list later stays.
//
// Where storage is refused the page is as T3 Code draws it: nothing here
// throws into the page or changes what its own calls do.
(() => {
  const origin = __KEEPER_ORIGIN__;
  const theme = __KEEPER_THEME__;
  if (!theme || location.origin !== origin) return;
  const THEMES = "t3code:themes:v1";
  const PICKED = "t3code:theme";
  const WRITTEN = "keeper:companion-theme:v1";
  let store;
  try {
    store = window.localStorage;
  } catch {
    return;
  }
  if (!store) return;
  const { getItem, setItem, removeItem } = Storage.prototype;
  const read = (key) => getItem.call(store, key);
  const write = (key, value) => setItem.call(store, key, value);
  // Whether the list is unfolded, as the client's sidebar keeps it.
  const LIST = "chat_thread_sidebar_open";
  const FOLDED = "keeper:companion-list-folded:v1";
  try {
    if (read(FOLDED) === null) {
      const kept = read(LIST);
      write(FOLDED, "1");
      if (kept === null) write(LIST, "false");
    }
  } catch {
    // The list is as the client draws it.
  }
  // The same theme whatever the order of its keys.
  const text = (value) =>
    JSON.stringify(value, (_, part) =>
      part && typeof part === "object" && !Array.isArray(part)
        ? Object.fromEntries(Object.entries(part).sort(([a], [b]) => (a < b ? -1 : 1)))
        : part,
    );
  // Whether the list holds a theme with keeper's id, once keeper's own is in it.
  const listed = () => {
    const stored = read(THEMES);
    const list = stored ? JSON.parse(stored) : [];
    if (!Array.isArray(list)) return false;
    const now = text(theme);
    const at = list.findIndex((entry) => entry && entry.id === theme.id);
    if (at < 0) list.push(theme);
    else {
      const found = text(list[at]);
      if (found === now || found !== read(WRITTEN)) return true;
      list[at] = theme;
    }
    // The record first: were only the list written, keeper's theme would be
    // taken for the person's.
    write(WRITTEN, now);
    write(THEMES, JSON.stringify(list));
    return true;
  };
  const pick = () => {
    try {
      if (!listed()) return;
      write(PICKED, theme.id);
      write("t3code:theme-appearance-mode", "system");
      removeItem.call(store, "t3code:theme-halves:v1");
    } catch {
      // The page keeps its own theme.
    }
  };
  pick();
  Storage.prototype.setItem = function (...args) {
    setItem.apply(this, args);
    if (this !== store || !String(args[0]).startsWith("t3code:default-theme-applied")) return;
    queueMicrotask(() => {
      pick();
      window.dispatchEvent(new StorageEvent("storage", { key: PICKED }));
    });
  };
})();
