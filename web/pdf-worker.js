// Renders PDF tiles off the page's thread with its own copy of the wasm module (main.js talks to it).
// In: {type: "open", asset, bytes}, {type: "render", ticket, asset, index, scale, x, y, w, h}.
// Out: {ticket, width, height, rgba} (rgba transferred) or {ticket, error: "not open" | "failed"}.
import init, { PdfRenderer } from "./pkg/oxnote_web.js";

const ready = init().then(
  () => new PdfRenderer(),
  (e) => {
    // an error thrown outside a handler reaches the page as the worker's error event: it renders inline then
    setTimeout(() => {
      throw e;
    });
    return new Promise(() => {});
  },
);

self.onmessage = async ({ data }) => {
  const renderer = await ready;
  if (data.type === "open") {
    renderer.open(data.asset, data.bytes);
    return;
  }
  if (data.type !== "render") return;
  let tile;
  try {
    tile = renderer.render(data.asset, data.index, data.scale, data.x, data.y, data.w, data.h);
  } catch (e) {
    self.postMessage({ ticket: data.ticket, error: String(e) === "not open" ? "not open" : "failed" });
    return;
  }
  const rgba = tile.rgba();
  const out = { ticket: data.ticket, width: tile.width(), height: tile.height(), rgba };
  tile.free();
  self.postMessage(out, [rgba.buffer]);
};
