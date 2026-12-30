// Renders PDF tiles and reads text lines off the page's thread with its own copy of the wasm module (main.js talks to
// it).
// In: {type: "open", asset, bytes}, {type: "render", ticket, asset, index, scale, x, y, w, h},
// {type: "lines", asset, index}.
// Out: {ticket, width, height, rgba} (rgba transferred) or {ticket, error: "not open" | "failed"},
// {lines, asset, index} (numbers for set_pdf_lines) or {lines: null, asset, index, error}, or
// {fatal: true, asset} once the wasm instance trapped (a panic in the PDF renderer): it is unusable after that, the
// page terminates this worker and starts another.
import init, { PdfRenderer } from "./pkg/oxnote_web.js";

const wasm = new URL("./pkg/oxnote_web_bg.wasm", import.meta.url);
/** @type {Promise<PdfRenderer>} */
const ready = init({ module_or_path: fetch(wasm, { cache: "no-cache" }) }).then(
  () => new PdfRenderer(),
  (e) => {
    // an error thrown outside a handler reaches the page as the worker's error event: it renders inline then
    setTimeout(() => {
      throw e;
    });
    return new Promise(() => {});
  },
);

let trapped = false;

/** @param {PdfRenderer} renderer
 * @param {PdfRequest} data */
function handle(renderer, data) {
  if (data.type === "open") {
    renderer.open(data.asset, data.bytes);
    return;
  }
  if (data.type === "lines") {
    const { asset, index } = data;
    try {
      const lines = renderer.lines(asset, index);
      self.postMessage({ lines, asset, index }, [lines.buffer]);
    } catch (e) {
      if (e instanceof WebAssembly.RuntimeError) throw e;
      self.postMessage({ lines: null, asset, index, error: String(e) });
    }
    return;
  }
  if (data.type !== "render") return;
  /** @type {import("./pkg/oxnote_web.js").RenderedTile} */
  let tile;
  try {
    tile = renderer.render(data.asset, data.index, data.scale, data.x, data.y, data.w, data.h);
  } catch (e) {
    if (e instanceof WebAssembly.RuntimeError) throw e;
    self.postMessage({ ticket: data.ticket, error: String(e) === "not open" ? "not open" : "failed" });
    return;
  }
  const rgba = tile.rgba();
  const out = { ticket: data.ticket, width: tile.width(), height: tile.height(), rgba };
  tile.free();
  self.postMessage(out, [rgba.buffer]);
}

self.onmessage = async ({ data }) => {
  const renderer = await ready;
  if (trapped) return;
  try {
    handle(renderer, data);
  } catch (e) {
    // a trap leaves the instance half-dead (borrow flags stay set): nothing more is answered here
    trapped = true;
    self.postMessage({ fatal: true, asset: data.asset, error: String(e) });
  }
};
