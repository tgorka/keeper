// An image the person pasted, handed to the page (AA/AD-1): WebKitGTK tells a
// page of such a paste with nothing in it. Run as a function's body in
// keeper's own script world, on the person's paste alone; the page can neither
// call it nor ask for it. `png` is the picture in base64.
const on = document.activeElement ?? document.body;
// What a frame holds is not the page's to be given.
if (!(on instanceof HTMLIFrameElement)) {
  const bytes = Uint8Array.from(atob(png), (one) => one.charCodeAt(0));
  const clipboardData = new DataTransfer();
  clipboardData.items.add(new File([bytes], "image.png", { type: "image/png" }));
  on.dispatchEvent(
    new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true, composed: true }),
  );
}
