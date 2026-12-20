/**
 * The keeper web extension's service worker: a click on the extension's button opens its page in a
 * tab. It speaks to nothing else; the page opens its own native port.
 */

interface ExtensionChrome {
  action: { onClicked: { addListener(listener: () => void): void } };
  runtime: { getURL(path: string): string };
  tabs: { create(properties: { url: string }): unknown };
}

const chrome = (globalThis as { chrome?: ExtensionChrome }).chrome;

chrome?.action.onClicked.addListener(() => {
  void Promise.resolve(chrome.tabs.create({ url: chrome.runtime.getURL("index.html") })).catch(
    (error: unknown) => {
      console.error("keeper web could not open its page", error);
    },
  );
});
