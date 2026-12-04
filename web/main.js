// The web viewer's page: file picking, the tree, input on the canvas. Rendering and notebooks live in the wasm
// module (crates/oxnote-web), built into ./pkg by scripts/build-web.sh.
import init, { Viewer } from "./pkg/oxnote_web.js";

const $ = (id) => document.getElementById(id);
const canvas = $("canvas");
const status = (text) => ($("status").textContent = text);

let viewer = null;
let selected = -1;
let pending = false;

function size() {
  const dpr = window.devicePixelRatio || 1;
  const r = canvas.getBoundingClientRect();
  canvas.width = Math.max(1, Math.round(r.width * dpr));
  canvas.height = Math.max(1, Math.round(r.height * dpr));
  return dpr;
}

// draws on the next animation frame; keeps drawing while the viewer wants more frames (PDF tiles, images)
function redraw() {
  if (pending || !viewer) return;
  pending = true;
  requestAnimationFrame(() => {
    pending = false;
    if (viewer.frame()) redraw();
  });
}

function select(index) {
  selected = index;
  viewer.show_page(index);
  for (const el of $("tree").querySelectorAll(".page")) {
    el.classList.toggle("selected", Number(el.dataset.page) === index);
  }
  redraw();
}

function showTree(rows) {
  const tree = $("tree");
  tree.replaceChildren();
  for (const row of rows) {
    const el = document.createElement("div");
    el.textContent = row.label;
    el.style.paddingLeft = `${8 + 14 * row.depth}px`;
    if (row.page === null) {
      el.className = row.depth === 0 ? "section" : "group";
    } else {
      el.className = "page";
      el.dataset.page = row.page;
      el.onclick = () => select(row.page);
    }
    tree.append(el);
  }
}

// files: [{path, file}] with paths relative to what was picked or dropped
async function open(files) {
  if (!viewer || files.length === 0) return;
  status(`reading ${files.length} files...`);
  const t0 = performance.now();
  for (const { path, file } of files) {
    viewer.add_file(path, new Uint8Array(await file.arrayBuffer()));
  }
  try {
    const rows = JSON.parse(viewer.open());
    showTree(rows);
    $("hint").hidden = true;
    const pages = rows.filter((r) => r.page !== null).length;
    status(`${pages} pages, ${viewer.warnings()} warnings, opened in ${Math.round(performance.now() - t0)} ms | ${viewer.backend()}`);
    selected = pages > 0 ? 0 : -1;
    if (selected >= 0) select(0);
  } catch (e) {
    status(String(e));
  }
}

const fromInput = (input) =>
  [...input.files].map((file) => ({ path: file.webkitRelativePath || file.name, file }));

// a dropped folder arrives as directory entries; walk them
async function fromDrop(items) {
  const out = [];
  const walk = async (entry, prefix) => {
    if (entry.isFile) {
      const file = await new Promise((ok, fail) => entry.file(ok, fail));
      out.push({ path: prefix + entry.name, file });
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      for (;;) {
        const batch = await new Promise((ok, fail) => reader.readEntries(ok, fail));
        if (batch.length === 0) break;
        for (const e of batch) await walk(e, `${prefix}${entry.name}/`);
      }
    }
  };
  for (const item of items) {
    const entry = item.webkitGetAsEntry?.();
    if (entry) await walk(entry, "");
  }
  return out;
}

function input() {
  const stage = $("stage");
  let drag = null;
  stage.addEventListener("pointerdown", (e) => {
    drag = { x: e.clientX, y: e.clientY };
    stage.setPointerCapture(e.pointerId);
  });
  stage.addEventListener("pointermove", (e) => {
    if (!drag || !viewer) return;
    const dpr = window.devicePixelRatio || 1;
    viewer.pan((e.clientX - drag.x) * dpr, (e.clientY - drag.y) * dpr);
    drag = { x: e.clientX, y: e.clientY };
    redraw();
  });
  stage.addEventListener("pointerup", () => (drag = null));
  stage.addEventListener(
    "wheel",
    (e) => {
      if (!viewer) return;
      e.preventDefault();
      const dpr = window.devicePixelRatio || 1;
      const r = canvas.getBoundingClientRect();
      if (e.ctrlKey || e.metaKey) {
        viewer.zoom_at(Math.exp(-e.deltaY / 300), (e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr);
      } else {
        viewer.pan(-e.deltaX * dpr, -e.deltaY * dpr);
      }
      redraw();
    },
    { passive: false },
  );
  stage.addEventListener("dragover", (e) => e.preventDefault());
  stage.addEventListener("drop", async (e) => {
    e.preventDefault();
    open(await fromDrop([...e.dataTransfer.items]));
  });
  $("pick-folder").onchange = (e) => open(fromInput(e.target));
  $("pick-files").onchange = (e) => open(fromInput(e.target));
  $("fit").onclick = () => {
    viewer?.fit_width();
    redraw();
  };
  new ResizeObserver(() => {
    if (!viewer) return;
    const dpr = size();
    viewer.resize(canvas.width, canvas.height, dpr);
    redraw();
  }).observe(stage);
}

async function main() {
  await init();
  size();
  try {
    // ?webgl forces WebGL2 (a broken WebGPU, tests)
    viewer = await Viewer.create(canvas, new URLSearchParams(location.search).has("webgl"));
  } catch (e) {
    status(`no WebGPU or WebGL2: ${e}`);
    return;
  }
  viewer.resize(canvas.width, canvas.height, window.devicePixelRatio || 1);
  status(`ready | ${viewer.backend()}`);
  input();
  // the page's own hook for tests: window.oxnote.open([{path, file}])
  window.oxnote = { open, viewer: () => viewer };
}

main();
