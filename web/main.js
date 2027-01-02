// The web viewer's page: file picking, the tree, input on the canvas. Rendering and notebooks live in the wasm
// module (crates/oxnote-web), built into ./pkg by scripts/build-web.sh.
import init, { Gpu, Viewer, build_info, glyph_manifest } from "./pkg/oxnote_web.js";
import { MOTION } from "./pkg/values.js";

import { createPresenter } from "./beat.js";
import { contacts, DRAWS, RESTS, SILENT } from "./contacts.js";
import { sturdyBuffers, sturdyContexts } from "./gpu.js";
import { SYNC_ICONS, TOUCH_ICONS, confirmPress, finishGlyph, installGlyphs, morph } from "./icons.js";
import {
  actionOf, focusedByKey, focusOn, focusPage, heldWith, keysReady, mac, moveFocus, turnOn, typesWhile,
} from "./keys.js";
import { closeMenu, menuAnchor, openMenu, renewMenu } from "./menu.js";
import { ask, modalOpen } from "./modal.js";
import { dismissHint, hintsInput } from "./hints.js";
import { holdNotices, notice, noticed, solved, sentence } from "./notices.js";
import { scrollBars } from "./scrollbars.js";
import { closeSettings, listShortcuts, openSettings, renderPressure, renderTouch, settingsOpen } from "./settings.js";
import { arrange, layoutReady, newPage, newSubpage, preview, rowsChanged, shell, showEditable } from "./shell.js";
import { currentItem, itemOf, markPage, newName, outline, reveal, settleName } from "./tree.js";

/** @returns {any} */
const $ = (id) => document.getElementById(id);
let canvas = $("canvas");

const { t, live, lang } = window.oxLang;
// A text the page shows is a function that gives it in the language of the moment, with its values taken when it was
// made: what is on screen changes with the language
/** @returns {string} */
const say = (text) => (typeof text === "function" ? text() : text);
// what Rust said, in every language at once
const rust = (json) => {
  const all = JSON.parse(json);
  return () => all[lang()] ?? all.en;
};
// why something failed: our words in the language, those of the browser and of libraries as they are
const whyOf = (e) => e?.say ?? (e?.said ? rust(e.said) : () => messageOf(e));
const failure = (text) => Object.assign(new Error(), { say: text });

// says what happened (`text`: see `say`) to screen readers. `kind`: "result" and "problem" are also shown as a notice (`shown`: in other
// words; `about`, `again`, `action`: see `notice`), "busy" on the page until the next word, "quiet" not at all
/** @param {unknown} text
 * @param {string} [kind]
 * @param {{shown?: unknown, about?: string, again?: boolean, action?: object}} [options] */
function status(text, kind = "problem", { shown = text, about, again, action } = {}) {
  live($("status"), () => say(text));
  $("busy").hidden = kind !== "busy";
  if (kind === "busy") live($("busy").firstElementChild, () => sentence(say(text)));
  if (kind === "result" || kind === "problem") notice(shown, { problem: kind === "problem", about, again, action });
}

/** @type {import("./pkg/oxnote_web.js").Viewer | null} */
let viewer = null;
// the index of the open page, -1 without one
let selected = -1;
// it is open, but the tree does not have it now
const AWAY = Infinity;
// its id, also while it is away
let openPage = null;
let pending = false;
// whether that animation frame draws, and since when it is asked to
let due = false;
let asked = 0;
// the folder the open notebook was picked from with showDirectoryPicker, which saving writes into; null for a
// notebook opened any other way (dropped, file inputs), which has nowhere to save
let folder = null;
// the folder's log files as this page last read or wrote them, by path: {handle, size, date}
/** @type {Map<string, KnownFile>} */
let logFiles = new Map();
// its oxnote.json: {path, handle, size, date, bytes} as it was opened, and the size and date the viewer knows now
/** @type {HeaderFile | null} */
let header = null;
// notebooks opened so far: a save in progress stops when this changes
let opens = 0;
// renders PDF tiles off this thread (null: inline in frame()); assets it has for the open notebook; tickets sent
/** @type {Channel<PdfRequest, PdfAnswer>} */
let worker = null;
/** @type {Set<string>} */
const workerAssets = new Set();
/** @type {Map<number, string>} */
const workerTickets = new Map();
// PDFs whose rendering trapped the worker's wasm: their tiles fail from now on, they are never sent again
const failedAssets = new Set();
let workerTiles = 0;
let workerRestarts = 0;
// tickets still with the worker when another notebook opened (tests)
let ticketsDropped = 0;
// the open notebook folder's assets by path: read when a page needs them (viewer.take_asset_requests), not at open
/** @type {Map<string, File>} */
let assetFiles = new Map();
let assetsFetched = 0;
// reads run at most this many at once, the rest wait in assetQueue: the bytes of one image page never pile up in
// the JS heap at once
const MAX_ASSET_READS = 4;
/** @type {string[]} */
let assetQueue = [];
let assetReads = 0;
let assetReadsPeak = 0;

function onContextLost() {
  contextLost = true;
  viewer?.lose();
  showCursor();
  presenter.lost();
}

// ?webgl forces WebGL2 (a broken WebGPU, tests)
const webgl = new URLSearchParams(location.search).has("webgl");

// what the canvas needs to move over to a worker's animation frames and back
const presenter = createPresenter({
  Gpu,
  webgl,
  stage: $("stage"),
  canvas: () => canvas,
  viewer: () => viewer,
  frame: onFrame,
  due: () => due,
  // a contact taken for lifted (SILENT) is none: its stroke goes on in whichever canvas is there by then
  busy: () => pointersDown.size > 0 || bars.dragging(),
  // the new canvas may lack files and PDF pages
  asks: () => {
    if (worker) sendTiles();
    fetchAssets();
  },
  contextLost: onContextLost,
  redraw,
  resized,
  // `now`: before the browser paints; a worker shows its picture already
  swapped: (next, now, fits) => {
    canvas = next;
    forgetRect();
    contextLost = false;
    // a frame asked for in the canvas before does not come
    pending = due = false;
    if (!fits) resized();
    else if (now) draw(0);
    else redraw();
  },
});

// lays the open page out in short tasks: input and frames come in between, and wait no longer than one of them
const PREPARE_MS = 8;
const PREPARE_BESIDE_FRAMES_MS = 4;
// strokes for the eraser and the lasso: one short step after each frame, one after the other once no frame came for a
// while, and none while a pointer is down
const HITS_MS = 6;
const HITS_BESIDE_FRAMES_MS = 2;
const CALM_MS = 100;
let calm = true;
let calmTimer = 0;
// the last frame has not had its step
let afterFrame = false;
// the pointers on the canvas; `size`: how many are down
const pointersDown = contacts({
  stop(c, up) {
    const how = up ? null : { stroke: viewer.pointer_how(), view: viewer.view_state() };
    if (up?.type === "pointercancel") viewer.pointer_cancel();
    else viewer.pointer_up(up?.timeStamp ?? NaN);
    afterEdit();
    return how;
  },
  free(c) {
    viewer.route_up(c.id, performance.now());
    viewer.stop_motion();
  },
  // what moved the view while a page opens is done once it is open
  moved: (c) => viewer.opening() || c.how?.view !== viewer.view_state(),
  go(c, at, e) {
    if (selected < 0 || !viewer.editable() || paused()) return null;
    viewer.stop_motion();
    if (c.state === SILENT) {
      const seen = viewer.pen_seen();
      const route = viewer.route_on(c.id, deviceOf(e), at[0], at[1], e.timeStamp, e.width, e.height);
      if (seen !== viewer.pen_seen()) saveSettings(true);
      if (route === GESTURE) return RESTS;
      if (route === IGNORED) return null;
      try {
        $("stage").setPointerCapture(c.id);
      } catch {}
    }
    beginStroke();
    if (c.how) viewer.pointer_on(deviceOf(e), e.buttons, c.how.stroke, ...at);
    else viewer.pointer_down(deviceOf(e), e.buttons, ...at);
    return DRAWS;
  },
  changed() {
    const wasDrawing = inking;
    inking = pointersDown.drawing !== null;
    if (wasDrawing !== inking && viewer) {
      const now = performance.now();
      let changed = false;
      if (!inking && folder) changed = viewer.write_dirty(!!viewer.changed_files().length || unsaved(), now);
      changed = viewer.write_inking(inking, now) || changed;
      scheduleWriteCheck();
      // A clean stroke starts Pending and can still be Pending at lift. Paint its deferred change once.
      syncStale ||= changed;
      if (!inking && syncStale) updateSync(false);
      if (!inking) historySoon();
    }
    holdNotices(pointersDown.size > 0);
    if (!pointersDown.size && viewer) prepareMore();
    // in a task of its own: the lift is being handled
    if (!pointersDown.size && (takeLater || writeLater || deferred.length)) setTimeout(lifted);
  },
});
// the finger that edits were refused, until it lifts or another one joins it
/** @type {number | null} */
let refusedFinger = null;
const steps = new MessageChannel();
let stepping = false;
// who waits for the page that is being opened
const arrivals = [];
steps.port1.onmessage = () => {
  stepping = false;
  const start = performance.now();
  const ms = strokesMs();
  if (ms) {
    afterFrame = false;
    viewer.hits_some(ms);
  } else if (viewer.preparing()) {
    if (viewer.prepare_some(pending ? PREPARE_BESIDE_FRAMES_MS : PREPARE_MS)) redraw();
  } else if (placesNow() && viewer.places_some(PREPARE_MS)) redraw();
  presenter.worked(performance.now() - start);
  if (!viewer.opening()) for (const go of arrivals.splice(0)) go();
  prepareMore();
};

const pageHere = () => viewer.opening() && new Promise((go) => arrivals.push(go));

// how long the strokes may take now, 0 for not now: input, frames and ink still on its way to the GPU go before them
function strokesMs() {
  if (pointersDown.size || !(calm ? !due : afterFrame) || viewer.ink_waiting() || !viewer.hits_waiting()) return 0;
  return calm ? HITS_MS : HITS_BESIDE_FRAMES_MS;
}

// whether the page that puts strokes at their places may go on: showing it takes long, so only while no input comes
const placesNow = () => calm && !due && !pointersDown.size && !viewer.ink_waiting() && viewer.places_waiting();

function frameDrawn() {
  calm = false;
  afterFrame = true;
  clearTimeout(calmTimer);
  calmTimer = setTimeout(() => {
    calm = true;
    prepareMore();
  }, CALM_MS);
}

function prepareMore() {
  if (stepping || !(viewer.preparing() || strokesMs() || placesNow())) return;
  stepping = true;
  steps.port2.postMessage(null);
}

// draws on the next animation frame; keeps drawing while the viewer wants more frames (PDF tiles, images)
function redraw() {
  if (!viewer) return;
  if (!due) asked = performance.now();
  due = true;
  prepareMore();
  // also if it was due before: `pending` alone says that a frame comes
  nextFrame();
}

// the stage has another size
function resized() {
  forgetRect();
  viewer.resize(...presenter.size());
  // a new size clears the canvas: drawn here, before the browser paints, or it shows blank until the next frame
  draw(0);
}

function onFrame() {
  pending = false;
  if (due) draw(performance.now() - asked);
  else sendInk();
}

function nextFrame() {
  if (pending) return;
  pending = true;
  presenter.schedule(onFrame);
}

// ink outside of the view goes to the GPU bit by bit; nothing on screen changes, so nothing is drawn for it
function sendInk() {
  // the page is about to go, the next one comes with a frame
  if (viewer.opening()) return;
  viewer.send_ink();
  if (viewer.ink_waiting()) return nextFrame();
  prepareMore();
  restSoon();
}

// after input, or for another page: while one is being opened a frame would show nothing of it and only hold it up
function redrawInput() {
  if (viewer.opening()) prepareMore();
  else redraw();
}

// the selected tool's cursor, hidden exactly while the frame on screen shows the hovering tip instead
/** @type {boolean | undefined} */
let titleCursor;
let toolCursor = "";
let shownCursor = null;
// the mouse is on a scroll bar
let overBar = false;
let contextLost = false;

function showCursor() {
  const cursor = overBar || selected < 0 ? "default" : !contextLost && viewer?.previewing() ? "none" :
    titleCursor == null ? toolCursor : titleCursor ? "text" : "default";
  if (cursor === shownCursor) return;
  shownCursor = cursor;
  $("stage").style.cursor = cursor;
}

// A WebGPU device is lost, maybe one that was given up (the viewer says so, also from within a call of it): its canvas
// draws no more frames
window.addEventListener("oxnote-device-lost", () => {
  try {
    showCursor();
  } catch {}
  setTimeout(() => viewer?.lost() && presenter.lost());
});
// after a crash of the viewer every call fails, before a frame or a move could give the cursor back; after any other
// error the next one hides it again
for (const type of ["error", "unhandledrejection"]) {
  window.addEventListener(type, /** @param {{error?: Error, reason?: Error} & Event} e */ (e) => {
    $("stage").style.cursor = shownCursor = toolCursor;
    const why = e.error ?? e.reason;
    // a call from within another one says that too, and does no harm
    if (why instanceof WebAssembly.RuntimeError || /recursive use of an object/.test(why?.message))
      setTimeout(() => gone() && crashed());
  });
}

// whether the viewer crashed within a call: no other one that changes it works any more
function gone() {
  try {
    viewer?.drop_retired();
    return false;
  } catch {
    return true;
  }
}

// said again after it was put away, but only for the next press or key: that fails as well
let crashIsTold = false;
for (const type of ["pointerdown", "keydown"])
  window.addEventListener(type, (e) => $("notices").contains(e.target) || (crashIsTold = false), true);

function crashed() {
  if (crashIsTold) return;
  crashIsTold = true;
  // a save that waits for a page finds out, too
  for (const go of arrivals.splice(0)) go();
  if (leaving) return;
  holdNotices(false);
  status(() => t.crashed, "problem", { about: "crash", action: { label: () => t.load_again, run: loadAgain } });
}

// a save that still runs may have all it needs, however long it takes
let leaving = false;
async function loadAgain() {
  leaving = true;
  if (running || savingFor)
    status(() => t.crash_saving, "problem", { about: "crash" });
  for (let last; last !== saving; ) await Promise.allSettled([(last = saving)]);
  location.reload();
}

// so long after the last frame, tiles loaded for scrolling are freed
const REST_MS = 5000;
let restTimer = 0;

function restSoon() {
  clearTimeout(restTimer);
  restTimer = setTimeout(() => viewer.rest(), REST_MS);
}

function draw(waited = 0) {
  let more;
  due = false;
  clearTimeout(restTimer);
  const start = performance.now();
  try {
    more = viewer.frame(/** @type {number}
     */ (presenter.far() ? null : document.timeline.currentTime) ?? start, waited);
    presenter.present();
  } catch (e) {
    // the page stops drawing: the cursor must not stay hidden
    contextLost = true;
    showCursor();
    throw e;
  }
  presenter.drawn(start, waited);
  showCursor();
  if (viewer.take_commands_ran()) afterEdit(false);
  if (!inking && selected >= 0) bars.follow();
  if (worker) {
    sendLineRequests();
    sendTiles();
  }
  fetchAssets();
  if (syncStale || panelOpen) syncAfterEdits();
  frameDrawn();
  // a queued key may have changed what needs the page laid out again
  prepareMore();
  if (more) redraw();
  else if (viewer.ink_waiting()) nextFrame();
  else restSoon();
}

// what the viewer asks for with a frame, mostly nothing
const NOTHING = [];
/** @param {string} json */
const requests = (json) => (json === "[]" ? NOTHING : JSON.parse(json));

// reads the assets the viewer asked for and hands them over; another notebook opened meanwhile gets nothing of it
function fetchAssets() {
  assetQueue.push(...requests(viewer.take_asset_requests()));
  while (assetReads < MAX_ASSET_READS && assetQueue.length > 0) readAsset(assetQueue.shift());
}

/** @param {string} path */
async function readAsset(path) {
  const file = assetFiles.get(path);
  const notebook = opens;
  assetsFetched++;
  assetReads++;
  let failed = false;
  assetReadsPeak = Math.max(assetReadsPeak, assetReads);
  try {
    const bytes = file && new Uint8Array(await file.arrayBuffer());
    failed = !bytes;
    // none: it is not in the folder
    if (notebook === opens) bytes ? viewer.provide_asset(path, bytes) : viewer.asset_unavailable(path);
  } catch (e) {
    failed = true;
    if (notebook === opens) viewer.asset_unavailable(path, e?.message || String(e));
  }
  assetReads--;
  if (notebook === opens) {
    if (failed) {
      syncStale = true;
      silentSync ||= inking || document.hidden;
    }
    redraw();
  }
  fetchAssets();
}

// hands a PDF to the worker once per notebook; false while its bytes are not here
/** @param {string} asset */
function openInWorker(asset) {
  if (workerAssets.has(asset)) return true;
  const bytes = viewer.pdf_bytes(asset);
  if (!bytes) return false;
  worker.postMessage({ type: "open", asset, bytes }, [bytes.buffer]);
  workerAssets.add(asset);
  return true;
}

// has the worker read the text lines the highlighter needs on the PDF pages in view
function sendLineRequests() {
  for (const { asset, index } of requests(viewer.take_line_requests())) {
    if (failedAssets.has(asset)) viewer.set_pdf_lines(asset, index, new Float32Array());
    else if (openInWorker(asset)) worker.postMessage({ type: "lines", asset, index });
    else viewer.pdf_lines_later(asset, index);
  }
}

/** @param {ReceivedPdf} result */
function linesDone({ lines, asset, index, error }) {
  if (error === "not open") { // i18n-ok: worker protocol
    workerAssets.delete(asset);
    viewer.pdf_lines_later(asset, index);
    redraw();
  } else viewer.set_pdf_lines(asset, index, lines ?? new Float32Array());
}

// keeps the worker busy with the most urgent tiles the last frame was missing, with each PDF once per notebook
function sendTiles() {
  for (;;) {
    /** @type {TileRequest[]} */
    const jobs = requests(viewer.take_tile_requests());
    if (jobs.length === 0) return;
    for (const job of jobs) {
      if (failedAssets.has(job.asset)) {
        viewer.tile_failed(job.ticket);
        continue;
      }
      // not read yet: the tile waits for the bytes; not in the folder: its tiles fail as inline, instead of being
      // asked for again every frame
      if (!openInWorker(job.asset)) {
        viewer.tile_without_bytes(job.ticket, job.asset);
        continue;
      }
      workerTickets.set(job.ticket, job.asset);
      worker.postMessage({ type: "render", ...job });
    }
  }
}

/** @param {MessageEvent<ReceivedPdf>} event */
function tileDone({ data }) {
  if (data.fatal) return workerTrapped(data.asset);
  if (data.lines !== undefined) return linesDone(data);
  const start = performance.now();
  const asset = workerTickets.get(data.ticket);
  workerTickets.delete(data.ticket);
  let shown = true;
  if (data.rgba) {
    workerTiles++;
    shown = viewer.set_tile(data.ticket, data.width, data.height, data.rgba);
  } else if (data.error === "not open") { // i18n-ok: worker protocol
    workerAssets.delete(asset);
    viewer.tile_unavailable(data.ticket);
  } else viewer.tile_failed(data.ticket);
  // the next one at once, not after the next frame
  sendTiles();
  if (shown) redraw();
  presenter.worked(performance.now() - start);
}

// the worker did not load or died: tiles render inline from now on, the ones it had are asked for again
function workerFailed(e) {
  if (!worker) return;
  console.warn("PDF worker failed, rendering PDF tiles inline", e.message ?? e);
  worker.terminate();
  worker = null;
  viewer.set_pdf_worker(false);
  viewer.pdf_lines_lost();
  for (const ticket of workerTickets.keys()) viewer.tile_unavailable(ticket);
  workerTickets.clear();
  redraw();
}

// the worker's wasm trapped (a panic in the PDF renderer) on `asset`: that instance is unusable, so a new worker
// takes over; the PDF fails from now on (inline it would take the page down), other tiles are asked for again
function workerTrapped(asset) {
  if (!worker) return;
  console.warn("PDF worker crashed on a PDF, restarting it; the PDF stays blank", asset);
  if (asset) failedAssets.add(asset);
  worker.terminate();
  worker = null;
  workerRestarts++;
  workerAssets.clear();
  for (const [ticket, a] of workerTickets) {
    if (failedAssets.has(a)) viewer.tile_failed(ticket);
    else viewer.tile_unavailable(ticket);
  }
  workerTickets.clear();
  viewer.pdf_lines_lost();
  startWorker();
  if (!worker) viewer.set_pdf_worker(false);
  redraw();
}

function startWorker() {
  if (new URLSearchParams(location.search).get("pdf") === "inline") return;
  try {
    worker = new Worker(new URL("./pdf-worker.js", import.meta.url), { type: "module" });
  } catch (e) {
    console.warn("no PDF worker, rendering PDF tiles inline", e);
    return;
  }
  worker.onmessage = tileDone;
  worker.onerror = workerFailed;
  viewer.set_pdf_worker(true);
}

/** @param {number} index */
function select(index) {
  if (index === selected && viewer.page_is_open(index)) return;
  // it stays on a page with writing that cannot be stored now, and says why
  if (viewer.show_page(index)) pageShown(index);
  else afterEdit();
}

// the viewer has another page open
/** @param {number} index */
function pageShown(index) {
  bars.skip();
  markSelected(index);
  showCursor();
  redrawInput();
}

function markSelected(index) {
  selected = index;
  markPage(index, index === AWAY);
  const page = index === AWAY ? openPage : (currentItem()?.id ?? null);
  if (index === AWAY || page !== openPage) pointersDown.turn();
  openPage = page;
  controls();
}

// what the open notebook and page allow now
function controls() {
  const editable = !!viewer?.editable();
  const files = editable && selected >= 0;
  $("insert-file").disabled = !files;
  $("insert").setAttribute("aria-disabled", !files);
  $("insert").tabIndex = files ? 0 : -1;
  showEditable(editable, treeRefusal());
  historyButtons();
}

// an asset arrived since the sync status was read
let syncStale = false;
let panelOpen = false;
let silentSync = false;
// the operations the notebook had then
let syncOps = 0;
// last resolved sync JSON and state, so animations and live announcements fire only on a real change
let lastSync = null;
let writeDeadline = null;
let writeFailure = null;

function readSync(compact = false) {
  return viewer?.sync_status(lang(), !!folder && !mayStillWrite(), say(writeFailure), mac, compact);
}

function scheduleWriteCheck() {
  const ms = viewer?.write_next_check_ms(performance.now());
  if (ms == null) {
    if (writeDeadline !== null) {
      clearTimeout(writeDeadline);
      writeDeadline = null;
    }
    return;
  }
  if (writeDeadline !== null) return;
  writeDeadline = setTimeout(() => {
    writeDeadline = null;
    if (viewer?.write_next_check_ms(performance.now()) != null) scheduleWriteCheck();
    else updateSync(!inking);
  }, ms);
}

/** @param {boolean} dirty */
function trackWrites(dirty) {
  if (!viewer) return;
  const changed = viewer.write_dirty(dirty, performance.now());
  scheduleWriteCheck();
  if (changed && !inking) updateSync(true);
}
let lastSyncState = null;
let lastTouchDraws = null;

const seenKey = (nb) => "oxnote-seen-conflicts/" + nb;
const emptySeen = '{"ids":[]}';

function seenEntries(key) {
  const extras = Object.keys(localStorage).filter((k) => k.startsWith(key + "/"));
  const base = localStorage.getItem(key);
  const chunks = [];
  if (base !== null) chunks.push(base);
  for (const k of extras) {
    const v = localStorage.getItem(k);
    if (v !== null) chunks.push(v);
  }
  return { chunks, extras };
}

function compactSeen(key, json, extras) {
  localStorage.setItem(key, json);
  for (const k of extras) localStorage.removeItem(k);
}

function loadSeenConflicts(compact = true) {
  const nb = viewer?.notebook_id();
  if (!nb) {
    viewer?.set_seen_conflicts(emptySeen);
    return;
  }
  const key = seenKey(nb);
  try {
    const { chunks, extras } = seenEntries(key);
    const json = viewer.join_conflicts(JSON.stringify(chunks));
    viewer.set_seen_conflicts(json);
    // Folding deletes entries, so only under the lock: without it another tab's new entry could be lost.
    if (compact && extras.length && navigator.locks) {
      const fold = () => {
        if (nb !== viewer?.notebook_id()) return;
        const now = seenEntries(key);
        if (!now.extras.length) return;
        const merged = viewer.join_conflicts(JSON.stringify(now.chunks));
        compactSeen(key, merged, now.extras);
        viewer.set_seen_conflicts(merged);
      };
      navigator.locks.request(key, fold).catch(() => {});
    }
  } catch {
    viewer?.set_seen_conflicts(emptySeen);
  }
}

function presentedConflicts() {
  const nb = viewer?.notebook_id();
  const ids = nb && viewer.presented_conflicts();
  return () => {
    if (nb && nb === viewer?.notebook_id()) markConflictsSeen(nb, ids);
  };
}

/** @param {string} nb
 * @param {string} ids */
async function markConflictsSeen(nb, ids) {
  const key = seenKey(nb);
  const write = () => {
    if (nb !== viewer?.notebook_id()) return;
    const { chunks, extras } = seenEntries(key);
    const json = viewer.mark_conflicts_seen(JSON.stringify(chunks), ids);
    if (navigator.locks) compactSeen(key, json, extras);
    else localStorage.setItem(key + "/" + crypto.randomUUID(), ids);
    viewer.set_seen_conflicts(json);
    updateSync(true);
  };
  try {
    if (navigator.locks) await navigator.locks.request(key, write);
    else write();
  } catch (e) {
    status(() => t.saving_failed(whyOf(e)()));
  }
}

function retrySyncNow() {
  // A paused save already follows the folder. Queuing save from inside saving makes it await itself.
  if (folder) return save(true);
  updateSync(true);
}

// the open side panel follows edits and arriving assets with the frame that shows them, but not while a stroke is drawn
function syncAfterEdits() {
  if (inking || (!syncStale && ($("sync").hidden || viewer.op_count() === syncOps))) return;
  updateSync(true);
}

function renderSyncActions(s) {
  const box = $("sync-actions");
  const held = box.contains(document.activeElement) && document.activeElement.dataset.syncAction;
  const buttons = [];
  if (s.actions.some((a) => a.id === "mark_seen")) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "plain";
    b.dataset.syncAction = "mark_seen";
    b.textContent = t.sync_mark_seen;
    panelSeen ??= presentedConflicts();
    const mark = panelSeen;
    b.onclick = () => {
      panelSeen = null;
      mark();
    };
    buttons.push(b);
  }
  if (s.actions.some((a) => a.id === "retry")) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "plain";
    b.dataset.syncAction = "retry";
    b.textContent = t.sync_retry_now;
    b.onclick = retrySyncNow;
    buttons.push(b);
  }
  box.hidden = !buttons.length;
  box.replaceChildren(...buttons);
  if (held) focusOn(buttons.find((b) => b.dataset.syncAction === held));
}

// the sync status of the open notebook: the header icon, its tooltip, accessible name, and while open, the side panel
function updateSync(animate = true) {
  const json = readSync(!panelOpen);
  animate &&= !silentSync;
  silentSync = syncStale = false;
  syncOps = viewer?.op_count();
  const button = $("sync-button");
  button.hidden = !json;
  if (!json) {
    lastSync = null;
    lastSyncState = null;
    button.setAttribute("aria-expanded", "false");
    button.classList.remove("on");
    delete button.dataset.state;
    $("sync-glyph").replaceChildren();
    panelOpen = false;
    $("sync").hidden = true;
    arrange();
    return;
  }
  const s = JSON.parse(json);
  if (!panelOpen && !menuAnchor() && lastSync?.tooltip === s.tooltip && lastSyncState === s.state) {
    lastSync = s;
    return;
  }
  const changed = lastSyncState !== null && lastSyncState !== s.state;
  const move = animate && changed && !inking;
  lastSync = s;
  lastSyncState = s.state;
  morph($("sync-glyph"), SYNC_ICONS[s.state], move ? MOTION.stateChangeMs : 0, true);
  button.dataset.state = s.state;
  button.dataset.hint = s.tooltip;
  button.setAttribute("aria-label", s.tooltip);
  button.classList.toggle("warn", s.warns);
  if (changed) $("sync-live").textContent = s.tooltip;
  if (menuAnchor() === button) renewMenu();
  if (!panelOpen) return;
  $("sync-summary").textContent = s.summary;
  renderSyncActions(s);
  $("sync-lines").replaceChildren(
    ...s.lines.map((line) => {
      const el = document.createElement("div");
      el.className = line.level;
      el.textContent = line.text;
      return el;
    }),
  );
}

let panelSeen = null;
// `asked`: somebody pressed for it, else it only tells something
function showSync(open, asked = false) {
  panelSeen = null;
  $("sync-button").setAttribute("aria-expanded", open);
  panelOpen = open;
  $("sync").hidden = !open;
  arrange();
  $("sync-button").classList.toggle("on", open);
  updateSync(false);
  if (!asked) return;
  const places = { inside: () => $("close-sync"), opener: () => $("sync-button") };
  moveFocus(open ? "panelOpens" : "closes", places);
}

function openSyncCard({ keyboard = false } = {}) {
  const button = $("sync-button");
  if (!lastSync) return;
  let mark;
  const build = () => {
    const cur = readSync();
    if (!cur) return closeMenu();
    const s = JSON.parse(cur);
    if (s.can_mark_seen) mark ??= presentedConflicts();
    const items = s.actions.map((a) => ({
      label: a.label,
      icon: a.icon,
      run: () => {
        if (a.id === "mark_seen") mark();
        else if (a.id === "retry") retrySyncNow();
        else if (a.id === "show_details") showSync(true, true);
      },
    }));
    openMenu(items, {
      anchor: button,
      label: s.tooltip,
      say: { glyph: SYNC_ICONS[s.state], name: s.name, lines: [s.means, s.todo] },
      keyboard,
      renew: build,
    });
  };
  dismissHint();
  build();
}

function openTouchCard({ keyboard = false } = {}) {
  if (!viewer) return;
  const button = $("touch");
  const build = () => {
    if (!viewer) return closeMenu();
    const tm = JSON.parse(viewer.touch_menu(lang()));
    const items = [];
    for (const entry of tm.entries) {
      if (entry.kind === "mode") {
        items.push({
          label: entry.label,
          more: entry.why ?? undefined,
          glyph: TOUCH_ICONS[entry.mode],
          on: entry.selected,
          run: () => {
            viewer.set_touch_mode(entry.mode);
            saveSettings();
          },
        });
      } else if (entry.kind === "settings") {
        items.push("-", {
          label: entry.label,
          icon: "gear",
          run: () => showSettings("writing"),
        });
      }
    }
    openMenu(items, {
      anchor: button,
      label: t.touch,
      say: { lines: [tm.say] },
      keyboard,
      renew: build,
    });
  };
  dismissHint();
  build();
}

// never under a stroke: once it has ended
let settingsWanted = false;
async function showSettings(category) {
  if (settingsWanted) return;
  settingsWanted = true;
  while (inking) await new Promise((go) => setTimeout(go, 30));
  settingsWanted = false;
  if (!modalOpen()) openSettings(category);
}

// how many pages there are and what opening them told, see `say`
let opened = null;

const facts = () => [
  say(opened),
  viewer?.editable() && !folder && t.facts_temporary,
  folder && t.facts_folder(folder.name),
  opened && !viewer?.editable() && t.facts_onenote,
  say(right.reason),
].filter(Boolean).join(" ") || t.no_notebook_open;

async function copy(text, done) {
  try {
    await navigator.clipboard.writeText(text);
    if (done) status(done, "result", { about: "clipboard" });
    return true;
  } catch {
    status(() => t.copy_refused, "problem", { about: "clipboard" });
    return false;
  }
}

// one command on pages, sections and groups: {rows, page, id}, null after it was refused and said why, "changed" if
// what it `expect`s is not so any more
/** @param {TreeCommand} command */
function treeEdit(command) {
  if (!viewer?.editable() || paused()) return null;
  pointersDown.cut();
  let done;
  try {
    done = JSON.parse(viewer.tree_edit(JSON.stringify(command)));
  } catch (e) {
    if (e?.code === "changed") return "changed";
    status(whyOf(e), "problem", { about: "tree" });
    return null;
  }
  edits++;
  solved("tree");
  followed(done);
  return done;
}

// shows these rows and the page that is open now, after the notebook changed
function followed({ rows, page, page_away: away }) {
  const before = openPage;
  outline(rows, select, { refresh: true, gone: (id) => viewer.entry_deleted(id) });
  const empty = !away && !rows.some((r) => r.page !== null);
  $("hint").hidden = !empty;
  if (empty) live($("hint"), () => t.no_pages);
  const next = page === null ? null : rows.find((r) => r.page === page)?.id ?? null;
  // it is back, in rows that are new to the list
  if (selected === AWAY && next !== null) reveal(itemOf(next));
  if (away) markSelected(AWAY);
  else if (page === null && !empty) select(0);
  else if (page !== null && next !== before) pageShown(page);
  else markSelected(page ?? -1);
  rowsChanged(empty);
  if (empty) {
    bars.skip();
    showCursor();
  }
  updateSync();
  afterEdit();
}

/** @param {string} id
 * @returns {TreeFacts | null} */
function treeFacts(id) {
  try {
    return JSON.parse(viewer.tree_facts(id));
  } catch (e) {
    status(whyOf(e), "problem", { about: "tree" });
    return null;
  }
}

// any press, also one that a menu keeps from everybody else: before the shell listens
window.addEventListener("pointerdown", (e) => {
  bars.cancel();
  pointersDown.press(e);
}, true);

shell({
  open: () => opens > 0,
  notebook: () => opens,
  editable: () => !!viewer?.editable(),
  page: () => selected >= 0,
  pageId: () => openPage,
  refusal: () => treeRefusal(),
  refused: () => paused(),
  treeEdit,
  named: saveButton,
  treeFacts,
  openPage: select,
  tool: () => selectedTool(),
  setTool,
  canvas: () => ({
    editable: viewer.editable(),
    selection: viewer.has_selection(),
    undo: viewer.can_undo(),
    redo: viewer.can_redo(),
  }),
  deleteSelection: () => {
    viewer.delete_selection();
    afterEdit();
  },
  typing: () => !!viewer?.editing_text(),
  boxText: () => viewer.text_copy(),
  // the text box as it is now; cut and paste do nothing and return false if it is another one by then
  boxTarget: () => {
    const target = viewer.text_target();
    // what was typed could not be stored: it says why
    if (!target) afterEdit();
    return target;
  },
  boxCut: (target) => {
    const done = viewer.text_cut(target) !== false;
    afterEdit();
    return done;
  },
  boxPaste: (text, target) => {
    const done = viewer.text_paste(text, target);
    afterEdit();
    return done;
  },
  boxSelectAll: () => {
    viewer.text_select_all();
    afterEdit();
  },
  boxEdits: () => viewer.editable() && !viewer.paused(),
  // a menu is asked for at a place of the window: whether the word there is selected for it
  pickText: (x, y, finger) => {
    const picked = !!viewer && selected >= 0 && viewer.text_pick(...inCanvas(x, y), finger);
    if (picked) afterEdit();
    return picked;
  },
  pickOn: (x, y) => {
    viewer?.text_pick_on(...inCanvas(x, y));
    redrawInput();
  },
  copy,
  // at a place of the window
  mayHold: (x, y) => !!viewer && !inking && pointersDown.size === 0 && viewer.holds_at(...inCanvas(x, y)),
  letGo: (id) => pointersDown.drop(id),
  closePanels: () => !$("sync").hidden && showSync(false),
  syncCard: (at) => openSyncCard(at),
  touchCard: (at) => openTouchCard(at),
  openSettings: showSettings,
  touchMode: () => JSON.parse(viewer?.settings() ?? "{}").touch ?? "auto",
  setTouchMode: (mode) => {
    viewer?.set_touch_mode(mode);
    saveSettings();
  },
  pressureOptions: () => JSON.parse(viewer?.pressure_options() ?? "[]"),
  choosePressure: (name) => {
    viewer.choose_response(name);
    saveSettings();
    redrawInput();
  },
  about: () => ({ renderer: viewer?.backend() ?? t.not_started, facts: facts() }),
  setLanguage,
});

const bars = scrollBars({
  version: () => viewer.view_version(),
  extent: () => viewer.view_extent(),
  opening: () => viewer.opening(),
  rect: () => rectOf(),
  scrollTo: (x, y) => viewer.scroll_to(x, y) && redraw(),
});

// why an edit may not start, null if it may
const pauseReason = () => (viewer?.paused() ? (right.reason ?? rust(viewer.paused())) : null);

// a notice says that changes wait
let waitSaid = false;

// what a notice says of the pause. What was typed or drawn before it is kept, and stored when edits go on
const pausedText = () => {
  const cause = right.cause;
  const why = cause ? () => t.paused_trying(say(cause)) : pauseReason();
  waitSaid = viewer.unsaved();
  return waitSaid ? () => t.waiting_changes(say(why)) : why;
};

// `again`: nobody asked for it, it was only tried once more
function tellPaused(again = false, text = pauseReason()) {
  status(text, "problem", { shown: pausedText(), about: "right", again, action: openAgain() });
}

// all files are written and something still waits: the log with what it changes was not in the folder at the last look
const waitsForLog = () =>
  !inking && !viewer.paused() && !viewer.needs_tick() && !viewer.changed_files().length && viewer.unsaved();

// an undo took back what waited
function waitOver() {
  if (!waitSaid || viewer.unsaved()) return;
  waitSaid = false;
  solved("waits");
  if (viewer.paused() && noticed("right")) tellPaused();
}

// says why the store refused something, if it did. It keeps that during a pause only, else it is lost
function tellError(again = false) {
  const said = viewer.take_error();
  if (!said) return;
  if (!viewer.paused()) {
    const err = rust(said);
    status(err, "problem", { shown: () => t.edit_lost(err()), about: "edit" });
    return;
  }
  tellPaused(again);
  if (!again) {
    controls();
    showSync(true);
  }
}

// how many changes the notice speaks of
let lostTold = 0;

// says what waited and went with the text box or page that another device deleted: nothing else tells it
function tellDropped() {
  const n = viewer.take_dropped();
  if (!n) return;
  lostTold = n + (noticed("dropped") ? lostTold : 0);
  const lost = lostTold;
  status(() => t.dropped_changes(lost), "problem", { about: "dropped" });
}

// why pages, sections and groups cannot be changed now, null if they can or never could
const treeRefusal = () =>
  viewer?.editable() && !viewer.tree_writable() ? (pauseReason() ?? (() => t.paused)) : null;

// true (and says why, with the sync panel open) while another tab writes the notebook or this device's log cannot be
// read: an edit started now could not be saved, so it is refused before it starts
function paused() {
  if (!pauseReason()) return false;
  tellPaused();
  showSync(true);
  return true;
}

// This page's right to write the open notebook. Which locks it holds and what the store knows of them (tendLocks), what
// it says (pauseReason), whether Save does anything and what is tried again by itself follow from it. Only setRight
// changes it.
//   none     nothing is open that can be saved
//   reading  another tab writes
//   waiting  the same, and this tab gets the lock when that one lets go of it
//   taking   it has the lock and reads what the other one wrote
//   failed   it had the lock, but the folder cannot be read: it let go of it and tries again
//   writing
//   paused   it has the lock, but the folder or this device's log in it cannot be read: it tries again
// `cause`: why the folder could not be read
let right = { state: "none", reason: null, cause: null };
const hasLock = () => ["taking", "writing", "paused"].includes(right.state);
const mayStillWrite = () => ["writing", "paused"].includes(right.state);
const retries = { failed: awaitTurn, paused: () => save(false) };

// what failed is tried again only while this tab can be seen, with growing pauses (ms)
const firstPause = 1000;
const longestPause = 60000;
let pause = firstPause;
let retryTimer = null;

function setRight(state, reason = null, cause = null) {
  right = { state, reason, cause };
  if (["none", "writing"].includes(state)) solved("right");
  showAccess();
  controls();
  clearTimeout(retryTimer);
  if (retries[state]) {
    retryTimer = setTimeout(tryAgain, pause);
    pause = Math.min(pause * 2, longestPause);
  } else if (state !== "taking") pause = firstPause;
}

// the word beside the title, only worth one when it is out of the ordinary
function showAccess() {
  const editable = !!viewer?.editable();
  const writes = editable && !!folder && right.state === "writing";
  const paused = editable && !!folder && !writes;
  const word = !editable ? t.read_only : !folder ? t.temporary_edits : writes ? t.folder : t.edits_paused;
  $("access").textContent = word;
  const more = say(right.reason) ?? (!folder && editable ? t.temporary_title : "");
  $("access").dataset.hint = more;
  $("access").dataset.hintCut = word;
  $("access").setAttribute("aria-description", more);
  $("access").hidden = !opens || writes;
  $("access").classList.toggle("warn", paused);
}

// the state the store is in, after an open or after it followed the folder
function rightFromStore() {
  const writer = writerNow();
  if (!writer) return setRight("none");
  if (writer.read_only) return setRight("reading");
  setRight(viewer.paused() ? "paused" : "writing");
}

function tryAgain() {
  clearTimeout(retryTimer);
  if (!document.hidden) retries[right.state]?.();
}

function shownOrHidden() {
  if (document.hidden) {
    finishGlyph($("sync-glyph"));
    finishGlyph($("touch-glyph"));
    return awaitTurn();
  }
  pause = firstPause;
  if (retries[right.state]) tryAgain();
  else awaitTurn();
}

// One writer per notebook and device id among this browser's tabs (Web Locks): the store writes only as an id whose
// lock is in `held` (name -> what lets go of it). A lock is asked for before the store needs it, one more is kept for
// an id nobody has yet. Without Web Locks every tab writes, and only the look at the log before a save keeps them
// apart.
const held = new Map();
// names the last open asked for while it is in progress. Each open has a set of its own: one that finds another here is
// given up, the user picked something else meanwhile
let openLocks = new Set();
const lockName = (notebook, device) => `oxnote ${notebook} ${device}`; // i18n-ok: lock name

// false if another tab has the lock (`ifAvailable`) or the wait for it was given up (`signal`)
function takeLock(name, options) {
  if (held.has(name)) return Promise.resolve(true);
  return new Promise((ok) => {
    const keep = (lock) => {
      if (!lock) return ok(false);
      return new Promise((free) => {
        held.set(name, free);
        ok(true);
      });
    };
    navigator.locks.request(name, options, keep).catch(() => ok(false));
  });
}

// what the user picked or dropped so far to open: the last one counts, however long it takes to list
let picks = 0;

// begins an open: one still in progress ends, and what it handed to the viewer goes
function beginOpen() {
  picks++;
  takeQuestionBack();
  viewer.drop_files("");
  openLocks = new Set();
  return openLocks;
}

// opens take their locks one after the other: a name asked for twice at once would seem to be another tab's
let locksTaken = Promise.resolve(null);
/** @param {Uint8Array} header
 * @param {Set<string>} mine */
function takeLocks(header, mine) {
  locksTaken = locksTaken.catch(() => {}).then(() => (mine === openLocks ? locksFor(header, mine) : null));
  return locksTaken;
}

// takes the locks for the notebook with this oxnote.json, whose names go into `mine`: {notebook, devices, spare}, null
// without a notebook or without Web Locks
/** @param {Uint8Array} header
 * @param {Set<string>} mine */
async function locksFor(header, mine) {
  const known = navigator.locks && viewer.lock_candidates(header, storedInstallation() ?? "");
  if (!known) return null;
  const { notebook, devices } = JSON.parse(known);
  const locks = { notebook, devices: [], spare: crypto.randomUUID() };
  const take = async (device) => {
    const name = lockName(notebook, device);
    mine.add(name);
    if (await takeLock(name, { ifAvailable: true })) locks.devices.push(device);
  };
  await Promise.all([...devices, locks.spare].map(take));
  return locks;
}

// who writes the open notebook if it came from a folder: {notebook, device, spare, read_only}
const writerNow = () => folder && JSON.parse(viewer.writer() ?? "null");

// makes the locks fit the state, and tells the store which it has: this device's and a spare one with the right to
// write, else none. An open in progress keeps those it asked for, a save that runs the one it writes under
async function tendLocks() {
  if (!navigator.locks) return;
  const writer = writerNow();
  const names = new Set(openLocks);
  const kept = (name) => names.has(name) || openLocks.has(name) || running?.lock === name;
  if (writer) {
    const { notebook, device } = writer;
    const notebooks = opens;
    const locks = { notebook, devices: [], spare: null };
    if (hasLock()) {
      const spare = writer.spare ?? crypto.randomUUID();
      for (const id of [device, spare]) {
        names.add(lockName(notebook, id));
        if (await takeLock(lockName(notebook, id), { ifAvailable: true })) locks.devices.push(id);
      }
      // the state it was for is over: whatever ended it tends the locks again
      if (notebooks !== opens || !hasLock()) return;
      if (locks.devices.includes(spare)) locks.spare = spare;
    }
    viewer.set_locks(JSON.stringify(locks), true);
  }
  for (const [name, free] of held) {
    if (kept(name)) continue;
    held.delete(name);
    free();
  }
}

// the wait of a tab that reads for the lock of the one that writes
let turn = null;

// asks for that lock while this tab can be seen: a hidden one, which the browser may freeze, never takes the notebook
// from a tab somebody looks at
function awaitTurn() {
  // whatever this tab does now, it no longer waits for the notebook it did
  turn?.abort();
  turn = null;
  if (!["reading", "waiting", "failed"].includes(right.state)) return;
  if (right.state === "waiting") setRight("reading");
  const writer = navigator.locks && writerNow();
  if (!writer || document.hidden || openLocks.has(lockName(writer.notebook, writer.device))) return;
  turn = new AbortController();
  turn.lock = lockName(writer.notebook, writer.device);
  takeTurn(turn.lock, turn.signal, opens);
}

async function takeTurn(name, signal, opened) {
  if (!(await takeLock(name, { ifAvailable: true }))) {
    if (signal.aborted || opened !== opens) return;
    setRight("waiting");
    if (!(await takeLock(name, { signal }))) return;
  }
  // too late: the wait that came after it uses the lock, or nobody does
  if (signal.aborted || opened !== opens) return turn?.lock === name ? undefined : tendLocks();
  setRight("taking", () => t.taking_over);
  try {
    await tendLocks();
    await followFolder(opened);
  } catch (e) {
    if (opened !== opens) return;
    // it has taken over, and something failed after that
    const error = whyOf(e);
    if (right.state !== "taking") return status(error, "problem", { about: "right" });
    const why = () => t.folder_unreadable(error());
    setRight("failed", why);
    status(() => t.trying_again(why()), "problem", { about: "right", again: true, action: openAgain() });
    return tendLocks();
  }
  if (opened !== opens) return;
  // the one that wrote went on under another id
  if (right.state === "reading") return awaitTurn();
  if (right.state === "paused") return tellPausedRetrying();
  status(() => t.tab_writes, "result", { about: "right" });
}

const tellPausedRetrying = () => {
  const why = pauseReason();
  tellPaused(false, () => t.trying_again(say(why)));
};

// what the user added besides text and strokes, which can come while a question is up as well: a file that was read, a
// deletion that was asked about first
let edits = 0;

// another value once the user made more. A stroke never ends under a question: none is asked before the lift
const made = () => `${viewer.text_edits()} ${edits} ${inking}`;

const unsaved = () => inking || newName() !== null || viewer.unsaved();

// before another notebook opens, what is not saved of the open one is written into its own folder; `wanted` turns false
// when that open is given up. Returns why it is not saved, and whether something was written: the log is not as it was
// read any more then
async function saveEdits(wanted) {
  const start = filesSaved;
  let wrote = false;
  for (let w = 0; w < 5 && wanted() && (running?.notebook === opens || savingFor?.notebook === opens); w++) {
    savingBefore();
    const active = running;
    // that save may wait for the lift
    if (mayStillWrite()) pointersDown.cut();
    const why = await saving;
    if (active?.wrote || filesSaved !== start) wrote = true;
    if (!wanted()) return { wrote, why: null };
    if (why && unsaved()) return { wrote, why };
  }
  // edits go on while it writes
  for (let i = 0; i < 5 && wanted() && unsaved(); i++) {
    if (!settleName()) {
      const name = newName();
      return { wrote: wrote || filesSaved !== start, why: () => t.name_refused(name) };
    }
    // a stroke that cannot be saved goes on: the other notebook may not open
    if (!folder) return { wrote, why: () => t.no_folder };
    if (mayStillWrite()) pointersDown.cut();
    savingBefore();
    const why = await save(false);
    if (filesSaved !== start) wrote = true;
    if (why) return { wrote, why };
  }
  return { wrote: wrote || filesSaved !== start, why: wanted() && unsaved() ? () => t.still_edited : null };
}

function savingBefore() {
  const name = folder.name;
  status(() => t.saving_before(name), "busy");
}

// the name of the open notebook and when it was saved last, for the question below
let openName = "";
let savedAt = null;
let takeQuestionBack = () => {};

// "yes": the edits may be lost, "other": try to save them once more, "": the notebook stays
async function askToLose(why) {
  $("busy").hidden = true;
  const [name, saved] = [openName, savedAt];
  const lost = () => saved === null ? t.lose_since_opened({ name, why: say(why) })
    : t.lose_since_saved({ name, time: new Date(saved).toLocaleTimeString(), why: say(why) });
  // the browser may only have to be asked for the folder again
  const target = mayStillWrite() ? folder : null;
  const answer = await ask(
    () => t.lose_title,
    lost,
    () => t.lose_edits,
    { cancel: () => t.stay, other: target ? () => t.save_and_open : "", withdrawn: (back) => (takeQuestionBack = back) },
  );
  if (answer === "other") await target.requestPermission?.({ mode: "readwrite" }).catch(() => {});
  return answer;
}

// files: [{path, file}] with paths relative to what was picked or dropped, or {path, error} for a file that could not
// be opened; dir: the folder handle they came from (showDirectoryPicker), which becomes the save target only if they
// open; locks: what takeLocks gave for it; stored: the installation as it was before the log was listed; mine: what
// beginOpen gave
/** @param {ListedFile[]} files
 * @param {FileSystemDirectoryHandle | null} [dir]
 * @param {object | null} [locks]
 * @param {string | null} [stored]
 * @param {Set<string> | null} [mine] */
async function open(files, dir = null, locks = null, stored = storedInstallation(), mine = null) {
  if (!viewer || files.length === 0) return;
  mine ??= beginOpen();
  const wanted = () => mine === openLocks;
  status(() => t.reading_files(files.length), "busy");
  const t0 = performance.now();
  // a notebook folder (the shortest path ending in oxnote.json) reads its assets on demand
  const root = rootOf(files);
  const lazy = new Map();
  const logs = new Map();
  let headerBytes = null;
  let headerFile = null;
  const listed = [];
  for (const { path, file, handle, error } of files) {
    if (root !== undefined && !error && path.startsWith(`${root}assets/`)) {
      viewer.add_asset_meta(path, file.size);
      lazy.set(path, file);
    } else listed.push({ path, file, handle, error });
  }
  // a file that cannot be read (a cloud file not downloaded yet) is reported, the rest still opens
  /** @param {Partial<ListedFile>} [entry] */
  const read = async ({ path, file, handle, error } = {}) => {
    try {
      if (error) throw new Error(error);
      return { path, bytes: file && (await bytesOf(file)) };
    } catch (e) {
      // a file that was replaced since it was listed cannot be read any more
      const now = await handle?.getFile().catch(() => null);
      return { path, error: messageOf(e), changed: now && !asLeft(now, dated(handle, file)) };
    }
  };
  // false if a log changed after it was listed
  const readAll = async (listed) => {
    let steady = true;
    // one read ahead: never more than two files in the JS heap
    let next = read(listed[0]);
    for (let i = 1; i <= listed.length; i++) {
      const { path, bytes, error, changed } = await next;
      if (mine !== openLocks) return false;
      next = read(listed[i]);
      const { handle, file } = listed[i - 1];
      const isLog = root !== undefined && path.startsWith(`${root}log/`);
      if (isLog) logs.set(path, error ? unread(handle) : dated(handle, file));
      if (isLog && changed) steady = false;
      if (error) viewer.add_unreadable(path, error);
      else {
        if (path === `${root}oxnote.json`) {
          headerBytes = bytes.slice();
          headerFile = { path, bytes: headerBytes, ...dated(handle, file) };
        }
        viewer.add_file(path, bytes);
      }
    }
    return steady;
  };
  let steady = await readAll(listed);
  if (mine !== openLocks) return;
  // before the log is compared below: the notebook may be the same one
  let { wrote, why } = await saveEdits(wanted);
  if (wrote) steady = false;
  if (mine !== openLocks) return;
  // a save of another tab replaces the log and stores how far it goes: both have to be from before it or from after it
  const readAgain = async () => {
    for (let i = 0; i < 5 && dir && root !== undefined; i++) {
      const now = storedInstallation();
      if (steady && now === stored) break;
      stored = now;
      const again = await listLogs(dir, root);
      if (mine !== openLocks) return;
      if (!again.length && logs.size) throw failure(() => t.log_gone);
      viewer.drop_files(`${root}log/`);
      logs.clear();
      steady = !again.length || (await readAll(again));
      if (mine !== openLocks) return;
      // what could not be written is not tried again, the user decides
      if (!why) ({ wrote, why } = await saveEdits(wanted));
      else wrote = false;
      if (wrote) steady = false;
      if (mine !== openLocks) return;
    }
  };
  // the other notebook was read before the user answered
  let answered = false;
  try {
    // The question comes last, when all is read: its answer is for the edits there are then, and nothing else happens
    // between it and the other notebook. If a save came in between, that is read and asked again
    for (;;) {
      await readAgain();
      if (!wanted()) return;
      if (!unsaved()) break;
      // a stroke that cannot be saved goes on, and nobody is asked under a pen that is down
      if (why && (inking || pointersDown.size)) {
        await new Promise((go) => setTimeout(go, 30));
        continue;
      }
      const [start, before] = [filesSaved, made()];
      const answer = why ? await askToLose(why) : "other";
      if (!wanted()) return;
      // a paste that waited for the clipboard, or a file, may have come after the question
      const same = filesSaved === start && made() === before;
      if (answer === "yes" && same && (!dir || storedInstallation() === stored)) {
        answered = true;
        break;
      }
      if (!answer) {
        viewer.drop_files("");
        const reason = why;
        status(() => t.not_opened_unsaved(say(reason)), "problem", { about: "open" });
        if (!dir) settleLocks();
        return;
      }
      if (answer === "other") ({ why } = await saveEdits(wanted));
      steady = false;
    }
  } catch (e) {
    if (mine !== openLocks) return;
    viewer.drop_files("");
    const error = whyOf(e);
    return status(() => t.not_opened(error()), "problem", { about: "open" });
  }
  try {
    viewer.set_installation(stored ?? undefined);
    if (locks) viewer.set_locks(JSON.stringify(locks), false);
    const rows = JSON.parse(viewer.open());
    pointersDown.turn();
    // without a folder to save into, nothing is written as this browser
    if (dir) storeInstallation(viewer.installation());
    folder = dir;
    savedAt = null;
    openName = files[0].path.split("/")[0];
    opens++;
    pause = firstPause;
    rightFromStore();
    assetFiles = lazy;
    logFiles = logs;
    header = headerFile;
    assetQueue = [];
    // a new notebook: the worker gets its PDFs again, replies to old tickets are ignored by the viewer
    workerAssets.clear();
    failedAssets.clear();
    ticketsDropped += workerTickets.size;
    workerTickets.clear();
    const id = root === undefined ? files[0].path.split("/")[0] : notebookId(headerBytes) ?? root;
    rowsChanged(true);
    outline(rows, select, { open: 0, id, name: notebookName(files, root) });
    const pages = rows.filter((r) => r.page !== null).length;
    $("hint").hidden = pages > 0;
    if (!pages) live($("hint"), () => t.no_pages);
    const ms = Math.round(performance.now() - t0);
    const warnings = viewer.warnings();
    lostTold = 0;
    solved("open", "save", "tree", "waits", "dropped");
    const counts = () => ({ pages: t.page_count(pages), warnings: t.warning_count(warnings), ms });
    opened = () => t.opened_facts(counts());
    const backend = viewer.backend();
    status(() => t.opened_status({ ...counts(), backend }), "quiet");
    if (warnings) notice(() => t.opened_warnings(warnings), { about: "opened" });
    // another tab writes this notebook, or its log cannot be read
    if (right.state === "reading") status(pauseReason(), "problem", { about: "right" });
    if (right.state === "paused") tellPausedRetrying();
    markSelected(-1);
    // it opened the first page already
    if (pages > 0) pageShown(0);
  } catch (e) {
    status(whyOf(e), "problem", { about: "open" });
  }
  controls();
  lastSyncState = null;
  clearTimeout(writeDeadline);
  writeDeadline = writeFailure = null;
  viewer.write_notebook(!folder);
  panelSeen = null;
  closeMenu();
  loadSeenConflicts();
  updateSync(false);
  afterEdit();
  if (answered && mayStillWrite()) {
    const notebook = opens;
    // a failure pauses the edits, which says why
    saving = saving.then(() => notebook === opens && followFolder(notebook)).then(() => {}, () => {});
  }
  if (!dir) settleLocks();
}

// after an open, whether it worked or not
function settleLocks() {
  tendLocks();
  awaitTurn();
}

// the log files of the notebook at `root`, a path that starts with the name of the picked folder. Only a notebook that
// has no log folder has none: one that cannot be listed is an error, not an empty notebook
async function listLogs(dir, root) {
  try {
    for (const name of [...root.split("/").slice(1, -1), "log"]) dir = await dir.getDirectoryHandle(name);
  } catch (e) {
    if (e.name === "NotFoundError") return [];
    throw e;
  }
  return fromDirectory(dir, `${root}log/`);
}

// the notebook's id in its oxnote.json
function notebookId(bytes) {
  try {
    return JSON.parse(new TextDecoder().decode(bytes)).notebook;
  } catch {
    return null;
  }
}

// what the folder or the OneNote files are called, as the user knows them
function notebookName(files, root) {
  const [top, inside] = files[0].path.split("/");
  const plain = (name) => name.replace(/\.(oxnote|one|onetoc2)$/i, "") || name;
  if (root !== undefined) {
    const name = root.split("/").at(-2);
    return name === undefined ? () => t.notebook : plain(name);
  }
  if (inside !== undefined) return plain(top);
  const sections = files.filter(({ path }) => /\.one$/i.test(path));
  const name = plain((sections[0] ?? files[0]).path);
  return sections.length > 1 ? () => t.name_and_more({ name, n: sections.length - 1 }) : name;
}

// the folder of the notebook among `files`: where the shortest path to an oxnote.json leads
const rootOf = (files) =>
  files
    .map(({ path }) => (path.endsWith("oxnote.json") ? path.slice(0, -"oxnote.json".length) : null))
    .filter((p) => p !== null && (p === "" || p.endsWith("/")))
    .sort((a, b) => a.length - b.length)[0];

// opens what showDirectoryPicker gave. The locks are taken before the log is looked at: no other tab writes it after
// that. Everything else is listed meanwhile
async function openFolder(dir) {
  let locks = null;
  let stored = storedInstallation();
  const mine = beginOpen();
  const rest = fromDirectory(dir, `${dir.name}/`, "log");
  // said below, once it is waited for
  rest.catch(() => {});
  try {
    const header = await dir.getFileHandle("oxnote.json").catch(() => null);
    if (header) locks = await takeLocks(await bytesOf(await header.getFile()).catch(() => new Uint8Array()), mine);
    let files = await rest;
    if (mine !== openLocks) return;
    files.push(...(await listLogs(dir, `${dir.name}/`)));
    if (!locks) {
      // the notebook is further down
      const root = rootOf(files);
      const file = files.find(({ path }) => path === `${root}oxnote.json`)?.file;
      locks = file ? await takeLocks(await bytesOf(file).catch(() => new Uint8Array()), mine) : null;
      stored = storedInstallation();
      if (locks) files = await fromDirectory(dir);
    }
    if (mine === openLocks) await open(files, dir, locks, stored, mine);
  } catch (e) {
    if (mine === openLocks) throw e;
  } finally {
    mine.clear();
    settleLocks();
  }
}

const insertable = /\.(png|jpe?g|gif|bmp|tiff?|webp|pdf)$/i;

// places images and PDFs on the open page of an editable notebook
/** @param {File[]} files */
async function insert(files) {
  if (!viewer?.editable() || selected < 0 || paused()) return;
  const [notebook, page] = [opens, openPage];
  for (const file of files) {
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      await pageHere();
      if (notebook !== opens || page !== openPage) {
        status(() => t.insert_other_page(file.name), "problem");
        break;
      }
      viewer.insert_file(file.name, bytes);
      edits++;
      status(() => t.inserted(file.name), "result", { about: "inserted" });
    } catch (e) {
      status(whyOf(e), "problem", { about: `insert ${file.name}` }); // i18n-ok: notice id
    }
  }
  afterEdit();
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

// where the canvas is in the window. Read again for each press, and when it may have moved: asking after a frame that
// moved the scroll bars has the browser lay out everything within the input event
let canvasRect = null;
const rectOf = () => (canvasRect ??= canvas.getBoundingClientRect());
const forgetRect = () => (canvasRect = null);

// how the viewer numbers what a pointer is, and what it answers of one that goes down
const DEVICES = { mouse: 0, pen: 1, touch: 2 };
/** @param {PointerEvent} e
 * @returns {number} */
const deviceOf = (e) => DEVICES[e.pointerType] ?? DEVICES.mouse;
const [IGNORED, , PANS, GESTURE] = [0, 1, 2, 3];
const SAMPLE = 6;

/** @param {number} x
 * @param {number} y
 * @returns {[number, number]} */
function inCanvas(x, y) {
  const dpr = window.devicePixelRatio || 1;
  const r = rectOf();
  return [(x - r.left) * dpr, (y - r.top) * dpr];
}

// writes where and how `e` was into `to` from `at` on: x, y, pressure, tilt, azimuth, time
/** @param {PointerEvent} e
 * @param {any} to
 * @returns {Sample} */
function read(e, to, at = 0) {
  const dpr = window.devicePixelRatio || 1;
  const r = rectOf();
  const pen = e.pointerType === "pen" && e.altitudeAngle !== undefined;
  to[at] = (e.clientX - r.left) * dpr;
  to[at + 1] = (e.clientY - r.top) * dpr;
  to[at + 2] = e.pointerType === "mouse" ? -1 : e.pressure;
  to[at + 3] = pen ? Math.PI / 2 - e.altitudeAngle : NaN;
  to[at + 4] = pen ? e.azimuthAngle : NaN;
  to[at + 5] = e.timeStamp;
  return to;
}
/** @param {PointerEvent} e
 * @returns {Sample} */
const sample = (e) => read(e, new Array(SAMPLE));
// for what is looked at once and not kept
const here = new Array(SAMPLE);

// the memory of the module, and in it the place where the viewer reads the samples of a move
let memory = null;
let sampled = null;
/** @type {Viewer | null} */
let sampledOf = null;
function samplePlace() {
  // memory that has grown is another one
  if (sampledOf !== viewer || sampled.buffer !== memory.buffer) {
    sampledOf = viewer;
    sampled = new Float64Array(memory.buffer, viewer.samples(), viewer.samples_max() * SAMPLE);
  }
  return sampled;
}

// this browser's device id (its edits go to its own log in the notebook folder) and how far the logs go that it wrote:
// opaque here, JSON.parse would round its numbers. Null without storage: the viewer then keeps its own while the page
// lives
function storedInstallation() {
  try {
    return localStorage.getItem("oxnote-installation") ?? "";
  } catch {
    return null;
  }
}

// what this tab stored last: something else there is from another tab
let lastStored = null;
// not stored: the browser keeps what it had
/** @param {string | undefined} json */
function storeInstallation(json) {
  try {
    if (!json) return;
    localStorage.setItem("oxnote-installation", json);
    lastStored = json;
    viewer.installation_stored(json);
  } catch (e) {
    console.warn("device id not saved", e);
  }
}

const tools = ["hand", "pen", "pencil", "marker", "eraser", "lasso", "text"];

// what the viewer last said: which tool is shown and which is selected
let displayed;
const selectedTool = () => tools[(viewer?.tools() ?? 0) >> 8 & 255];

/** @param {string} tool */
function setTool(tool) {
  viewer?.set_tool(tool);
  displayed = null;
  afterEdit();
}

// colour and width of the selected writing tool; empty for the others
function penRow() {
  const row = JSON.parse(viewer?.pen_row(lang()) ?? "null");
  const button = (kind, label, on, choose) => {
    const el = document.createElement("button");
    el.className = kind;
    el.dataset.hint = label;
    el.setAttribute("aria-label", label);
    el.setAttribute("aria-pressed", on);
    el.classList.toggle("on", on);
    el.onclick = () => {
      choose();
      saveSettings();
      const at = [...$("pen-row").children].indexOf(el);
      penRow();
      // the pointer may rest over the page with its tip
      redrawInput();
      // the row was rebuilt: the keyboard stays on the control
      $("pen-row").children[at]?.focus();
    };
    return el;
  };
  const dot = (px, color) => {
    const el = document.createElement("i");
    if (px) el.style.width = el.style.height = `${px}px`;
    if (color) el.style.background = color;
    return el;
  };
  const group = (text = "") => Object.assign(document.createElement("span"), { className: "group", textContent: text });
  const items = [];
  if (row) {
    for (const c of row.colors) {
      const el = button("color", t[`color_${c.name}`], c.on, () => viewer.choose_color(c.name));
      el.dataset.choice = c.name;
      el.append(dot(0, c.css));
      items.push(el);
    }
    items.push(group());
    for (const w of row.widths) {
      const el = button("width", w.name, w.on, () => viewer.choose_width(w.mm));
      el.dataset.choice = w.mm;
      el.append(dot(16 * w.dot));
      items.push(el);
    }
  }
  if (row) items.push(preview(row));
  const held = $("pen-row").contains(document.activeElement);
  $("pen-row").replaceChildren(...items);
  if (held) focusPage();
}

let tickTimer = null;
let holdTimer = null;

function saveButton() {
  if (!viewer) return;
  const n = viewer.changed_files().length;
  const label = n ? t.save_count(n) : t.save;
  // also a text that stays the same makes the browser paint, here with every move of a stroke
  if ($("save").textContent !== label) {
    $("save").lastElementChild.textContent = label;
    $("save").setAttribute("aria-label", label);
    $("save").dataset.hint = label;
  }
  const dirty = !!folder && (!!n || unsaved());
  turnOn($("save"), dirty);
  if (!inking) trackWrites(dirty);
}

function historyButtons() {
  turnOn($("undo"), !!viewer?.can_undo());
  turnOn($("redo"), !!viewer?.can_redo());
}

// After a lift, in the frame after the one with the stroke: a button that changes is painted anew, and the picture of
// the stroke would wait for that, by one frame. Also if the next stroke has begun: the button works during it
let historyDue = false;
function historySoon() {
  if (historyDue) return;
  historyDue = true;
  requestAnimationFrame(() => requestAnimationFrame(() => {
    historyDue = false;
    historyButtons();
  }));
}

// the eraser while the pen erases or would, else the selected tool; true if another one is selected than before
function showTool() {
  const now = viewer.tools();
  if (now === displayed) return false;
  const [shown, selected, lent] = [tools[now & 255], tools[now >> 8 & 255], now >> 16];
  const row = displayed == null || (displayed >> 8 & 255) !== (now >> 8 & 255);
  const other = row || displayed >> 16 !== now >> 16;
  displayed = now;
  for (const tool of tools) {
    const button = $("t-" + tool);
    button.classList.toggle("on", tool === shown);
    button.setAttribute("aria-pressed", tool === shown);
  }
  const temporary = shown === "eraser" && selected !== shown;
  $("t-eraser").classList.toggle("temporary", temporary);
  $("t-eraser").setAttribute("aria-label", temporary ? t.temporary_eraser : t.tool_eraser);
  if (!other) return false;
  if (row) penRow();
  toolCursor = lent || selected === "hand" ? "grab" : selected === "text" ? "text" : "crosshair";
  showCursor();
  return true;
}

function afterEdit(requestDraw = true) {
  if (!viewer) return;
  const renamed = viewer.take_title_rows();
  if (renamed) return followed(JSON.parse(renamed));
  showTool();
  tellError();
  waitOver();
  saveButton();
  // a stroke changes them once it ends
  if (!inking) historyButtons();
  // keys and IME input reach an open text box through the off-screen textarea
  const text = $("text-input");
  if (viewer.editing_text()) {
    const mode = viewer.text_quiet() ? "none" : "";
    if (text.inputMode !== mode) {
      text.inputMode = mode;
      // the screen keyboard comes with the focus only
      if (!mode && document.activeElement === text) text.blur();
    }
    if (document.activeElement !== text && !document.activeElement.closest("aside, nav, dialog, #menu")) {
      text.focus({ preventScroll: true });
    }
  } else if (document.activeElement === text) focusPage();
  // typed text is written after a pause in typing, which needs the editor clock to move; while edits are paused it is
  // written by what ends that
  if (viewer.tick_due() && !tickTimer) {
    if (viewer.paused()) {
      if (!inking) tellPaused(true);
    } else tickTimer = setTimeout(() => {
      tickTimer = null;
      viewer.tick();
      afterEdit();
    }, 100);
  }
  awaitHold();
  if (requestDraw) redrawInput();
}

// a stroke held still snaps to a shape, also when the pointer sends nothing; one timer, which looks again when due and
// draws only what changed: the stroke may have moved on or ended
function awaitHold() {
  const due = holdTimer ? undefined : viewer?.hold_due();
  if (due === undefined) return;
  holdTimer = setTimeout(() => {
    holdTimer = null;
    if (viewer?.hold()) afterEdit();
    else awaitHold();
  }, Math.ceil(due));
}

// What the shortcuts do, by the names of the table; all others of the page are tools. Those that repeat queue until the
// next animation frame, so that bursts coalesce into one canvas update and one redraw. Undo closes a text box first.
/** @type {Record<string, (e: KeyboardEvent) => unknown>} */
const actions = {
  NewPage: (e) => !e.repeat && viewer.editable() && newPage(),
  NewSubpage: (e) => !e.repeat && viewer.editable() && newSubpage(),
  Save: (e) => !e.repeat && save(),
  Undo: (e) => viewer.queue_undo(e.repeat) && redrawInput(),
  Redo: (e) => viewer.queue_redo(e.repeat) && redrawInput(),
  FitWidth() {
    viewer.queue_fit_width();
    redrawInput();
  },
  DeleteSelection(e) {
    viewer.queue_delete_selection(e.repeat);
    redrawInput();
  },
};

/** @param {string} action
 * @param {KeyboardEvent} e */
function act(action, e) {
  if (actions[action]) {
    e.preventDefault();
    return actions[action](e);
  }
  if (e.repeat || !viewer.tool_key(action, e.timeStamp)) return;
  e.preventDefault();
  afterEdit();
}

let lastKeyRepeat = false;

/** @param {KeyboardEvent} e */
function textKey(e) {
  lastKeyRepeat = e.repeat;
  if (!viewer || e.isComposing) return;
  const action = actionOf(e, "text");
  if (actions[action]) return act(action, e);
  if (viewer.queue_text_key(e.key, heldWith(e), e.repeat)) {
    e.preventDefault();
    redrawInput();
  }
}

// the open text box: keys go to queue_text_key, typed and IME-committed text to queue_text_input, then the textarea
// is cleared
function textInput() {
  /** @type {HTMLTextAreaElement} */
  const text = $("text-input");
  let composing = false;
  /** @param {string} s */
  const take = (s, repeat = false) => {
    text.value = "";
    if (s) {
      viewer.queue_text_input(s, repeat);
      redrawInput();
    }
  };
  text.addEventListener("keydown", textKey);
  text.addEventListener("compositionstart", () => (composing = true));
  text.addEventListener("compositionend", (e) => {
    composing = false;
    take(e.data, false);
  });
  text.addEventListener("input", (e) => {
    if (!composing && !e.isComposing) take(text.value, lastKeyRepeat);
  });
  text.addEventListener("copy", (e) => {
    const s = viewer?.text_copy();
    if (s == null) return;
    e.clipboardData.setData("text/plain", s);
    e.preventDefault();
  });
  text.addEventListener("cut", (e) => {
    const s = viewer?.text_cut();
    afterEdit();
    if (s == null) return;
    e.clipboardData.setData("text/plain", s);
    e.preventDefault();
  });
  text.addEventListener("paste", (e) => {
    e.preventDefault();
    viewer?.text_paste(e.clipboardData.getData("text/plain"));
    afterEdit();
  });
}

// every file under `dir`, the files of one folder looked at together; without the folder `skip`. A path that is
// `known` is listed without a look at the file
/** @param {FileSystemDirectoryHandle} dir
 * @param {string} [prefix]
 * @param {string | null} [skip]
 * @param {Map<string, File> | null} [known]
 * @returns {Promise<ListedFile[]>} */
async function fromDirectory(dir, prefix = `${dir.name}/`, skip = null, known = null) {
  const files = [];
  const folders = [];
  const look = (path, handle) =>
    handle.getFile().then(
      (file) => ({ path, handle, file }),
      (e) => ({ path, error: messageOf(e) }),
    );
  for await (const [name, handle] of dir.entries()) {
    if (handle.kind === "file") {
      const path = prefix + name;
      files.push(known?.has(path) ? { path } : look(path, handle));
    } else if (name !== skip) folders.push([handle, `${prefix}${name}/`]);
  }
  const out = await Promise.all(files);
  for (const [folder, path] of folders) out.push(...(await fromDirectory(folder, path, null, known)));
  return out;
}

/** @returns {string} */
const messageOf = (e) => e?.message || String(e);
/** @param {File} file */
const bytesOf = async (file) => new Uint8Array(await file.arrayBuffer());
/** @param {FileSystemFileHandle} handle
 * @param {File} file
 * @returns {KnownFile} */
const dated = (handle, file) => ({ handle, size: file.size, date: file.lastModified });
// there, but never as left: every look says again that it cannot be read
/** @param {FileSystemFileHandle} handle
 * @returns {KnownFile} */
const unread = (handle) => ({ handle });
const asLeft = (file, known) => file.size === known?.size && file.lastModified === known.date;

const soon = () => new Promise((go) => setTimeout(go, 50));

// until no stroke is drawn and the page that was opened is there
async function idle() {
  for (;;) {
    // fails if the viewer crashed: what is drawn then never ends
    if (viewer.opening()) await pageHere();
    else if (inking) await soon();
    else return;
  }
}

// reads what others changed in the open notebook's folder; the store decides what that means for this tab's id, edits
// and right to write (Opened::follow). If the folder or this device's log cannot be read, it fails and what is not
// saved stays; edits pause in a tab that writes
async function followFolder(notebook) {
  try {
    await readNews(notebook);
  } catch (e) {
    if (notebook === opens && mayStillWrite()) {
      // the page waits for no stroke, but the store must not change under one
      await idle();
      if (notebook === opens) {
        if (!viewer.paused()) viewer.pause(messageOf(e), e?.said);
        setRight("paused", null, whyOf(e));
        updateSync();
      }
    }
    throw e;
  }
}

async function readNews(notebook) {
  await idle();
  if (notebook !== opens) return;
  const target = folder;
  const files = await fromDirectory(target, `${target.name}/`, null, assetFiles);
  if (notebook !== opens) return;
  // not looked for: another notebook further down must not take the place of one whose oxnote.json is away
  const root = header.path.slice(0, -"oxnote.json".length);
  const [changed, logs, assets] = [[], new Map(), []];
  let [news, left] = [null, null];
  for (const { path, file, handle, error } of files) {
    if (path.startsWith(`${root}assets/`)) {
      if (file && !assetFiles.has(path)) assets.push({ path, file });
      continue;
    }
    if (path === header.path) {
      try {
        if (error) throw new Error(error);
        // its size and date do not tell whether it is as the store took it last
        const bytes = await bytesOf(file);
        if (header.date === undefined || `${bytes}` !== `${header.bytes}`) news = { bytes };
        left = dated(handle, file);
      } catch (e) {
        news = { error: messageOf(e) };
      }
      continue;
    }
    if (!path.startsWith(`${root}log/`)) continue;
    if (!error && asLeft(file, logFiles.get(path))) {
      logs.set(path, logFiles.get(path));
      continue;
    }
    try {
      if (error) throw new Error(error);
      changed.push({ path, handle, bytes: await bytesOf(file) });
      logs.set(path, dated(handle, file));
    } catch (e) {
      changed.push({ path, handle, error: messageOf(e) });
      logs.set(path, unread(handle));
    }
  }
  const there = new Set(files.map((f) => f.path));
  await idle();
  if (notebook !== opens) return;
  // none of it counts as read before the store took it: after a failure all is handed over again, whatever its date
  if (!there.has(header.path) || news) {
    header.date = undefined;
    header.moved = !!news?.bytes && `${news.bytes}` !== `${header.bytes}`;
    if (news?.error) viewer.news_unreadable(header.path, news.error);
    else if (news) viewer.news_file(header.path, news.bytes);
    else viewer.news_gone(header.path);
  }
  for (const { path, handle, bytes, error } of changed) {
    logFiles.set(path, unread(handle));
    if (error) viewer.news_unreadable(path, error);
    else viewer.news_file(path, bytes);
  }
  for (const [path, { handle }] of logFiles) {
    if (there.has(path)) continue;
    logFiles.set(path, unread(handle));
    viewer.news_gone(path);
  }
  for (const { path, file } of assets) viewer.news_asset(path, file.size);
  let followedTo;
  try {
    followedTo = viewer.follow(storedInstallation() ?? undefined);
  } finally {
    tellDropped();
  }
  const { installation, ...now } = JSON.parse(followedTo);
  Object.assign(header, left, news?.bytes && { bytes: news.bytes, moved: false });
  for (const { path, file } of assets) assetFiles.set(path, file);
  logFiles = logs;
  storeInstallation(installation);
  rightFromStore();
  if (running?.notebook === notebook) running.lock = ownLock();
  await tendLocks();
  if (notebook !== opens) return;
  followed(now);
}

// whether oxnote.json is another one than the store took last, or cannot be read: the folder is read again then
const headerChanged = () =>
  header?.handle?.getFile().then((file) => !asLeft(file, header), () => true);

// the notebook of an oxnote.json, null if the store would not open it: it reads the file itself, so nothing passes here
// that it refuses
/** @param {Uint8Array} bytes */
const notebookOf = (bytes) => JSON.parse(viewer.lock_candidates(bytes, "") ?? "null")?.notebook ?? null;

// whether oxnote.json, read now, still is of this notebook and in the format this page writes. It does not matter what
// the store or this page know of it: nothing goes into a folder without this
async function headerFits() {
  const mine = header;
  try {
    const notebook = notebookOf(await bytesOf(await mine.handle.getFile()));
    if (notebook !== null && notebook === notebookOf(mine.bytes)) return true;
  } catch {}
  mine.date = undefined;
  return false;
}

// the folder has another format or notebook now: what opens it as it is
const openAgain = () =>
  header?.moved && viewer.paused()
    ? {
      label: () => t.open_again,
      run: () => openFolder(folder).catch((e) => status(whyOf(e), "problem", { about: "open" })),
    }
    : null;

// saves run one after the other
/** @type {Promise<void | (() => string)>} */
let saving = Promise.resolve();
// the one that runs, with the lock it writes under: {notebook, lock, wrote}
let running = null;
// the newest queued save, set synchronously so an open never races ahead before its microtask starts
let savingFor = null;
// total files written back across saves, so saveEdits knows whether anything actually reached disk
let filesSaved = 0;

const ownLock = () => {
  const writer = writerNow();
  return writer && lockName(writer.notebook, writer.device);
};

// the pending save that was asked for under a stroke and waits for its lift
let atLift = null;

// writes the changed files (this device's log, new assets) back into the folder picked with showDirectoryPicker, if
// this tab may write there. `pressed`: somebody asked for it, else it is a new try while writing is paused, or another
// notebook is about to open. Returns, once it ends, why it failed
function save(pressed = true) {
  if (!viewer || !folder) return;
  if (pressed && inking && atLift?.notebook === opens) return saving;
  // the name that was refused: it is said why, and the rest is saved
  const refused = pressed && !settleName() ? newName() : null;
  const notebook = opens;
  const pending = { notebook };
  if (pressed && inking) atLift = pending;
  savingFor = pending;
  saving = saving.then(async () => {
    if (notebook !== opens) {
      if (atLift === pending) atLift = null;
      if (savingFor === pending) savingFor = null;
      return;
    }
    try {
      // a tab that only reads says why
      if (!mayStillWrite()) return paused() ? pauseReason() : undefined;
      running = { notebook, lock: ownLock(), wrote: false };
      return await writeBack(notebook, pressed, refused, pending);
    } catch (e) {
      const why = whyOf(e);
      if (notebook === opens) {
        writeFailure = why;
        viewer.write_failed(say(why), !!viewer.changed_files().length || unsaved(), performance.now());
        scheduleWriteCheck();
        updateSync(true);
      }
      status(() => t.saving_failed(why()), "problem", { about: "save", again: !pressed });
      // it may have failed before it came to a new try
      if (right.state === "paused" && notebook === opens) setRight("paused", right.reason, right.cause);
      return why;
    } finally {
      running = null;
      if (atLift === pending) atLift = null;
      if (savingFor === pending) savingFor = null;
      if (notebook !== opens) await tendLocks().catch(() => {});
    }
  });
  return saving;
}

async function writeBack(notebook, pressed, refused, pending) {
  // the notebook and folder this save is for: another one opened meanwhile gets nothing of it
  const moved = () => opens !== notebook;
  await idle();
  if (moved()) return;
  if (atLift === pending) atLift = null;
  // what was typed into an open text box goes into the log first
  viewer.text_blur();
  tellError(!pressed);
  const target = folder;
  let saved = 0;
  let why;
  const looks = [];
  try {
    const stored = storedInstallation();
    const lost = stored && stored !== lastStored && viewer.id_lost(stored);
    const waited = right.state === "paused";
    if (waited || lost || waitsForLog() || (await headerChanged())) await followFolder(notebook);
    const mayWrite = () => {
      if (right.state === "paused") throw failure(rust(viewer.paused()));
    };
    mayWrite();
    for (let round = 1; !moved(); round++) {
      const paths = viewer.changed_files();
      if (paths.length) storeInstallation(viewer.installation_before_saving(storedInstallation() ?? ""));
      let foreign = false;
      for (const path of paths) {
        if (moved()) break;
        const done = await writeFile(target, path, moved, looks);
        if (done) {
          saved++;
          filesSaved++;
          if (running) running.wrote = true;
        }
        foreign = done === false;
        if (foreign) break;
      }
      if (moved()) break;
      if (!foreign) {
        if (paths.length) storeInstallation(viewer.installation_after_saving(storedInstallation() ?? ""));
        break;
      }
      // a new id has a file nobody else knows, so a second round is the rule
      if (round === 5) throw failure(() => t.log_changing);
      await Promise.all(looks);
      await followFolder(notebook);
      if (!moved()) mayWrite();
    }
    if (moved()) status(() => t.save_stopped, "problem", { about: "save" });
    else if (waitsForLog() && (await soon(), waitsForLog())) {
      // a key that was pressed just now is done after that time
      if (saved) savedAt = Date.now();
      why = () => t.waits_log;
      solved("save");
      waitSaid = true;
      status(why, "problem", { about: "waits", again: !pressed });
    } else if (saved || pressed) {
      if (saved || refused === null) savedAt = Date.now();
      solved("save", "waits");
      const [count, name] = [saved, target.name];
      const shown = !count ? () => t.nothing_to_save : () => t.saved_in(name);
      if (refused === null) {
        status(() => t.saved_files(count), pressed ? "result" : "quiet", { shown, about: "saved" });
      } else status(() => t.saved_but_name({ n: count, name: refused }), "problem", { about: "save" });
    } else if (waited) status(() => t.log_back, "result", { about: "right" });
    if (!moved()) {
      const stillDirty = !!viewer.changed_files().length || unsaved();
      let changed;
      if (why) {
        writeFailure = why;
        changed = viewer.write_failed(say(why), stillDirty, performance.now());
      } else {
        writeFailure = null;
        changed = viewer.write_succeeded(stillDirty, performance.now());
      }
      scheduleWriteCheck();
      saveButton();
      if (inking) syncStale ||= changed || !!why;
      else if (changed || why) updateSync(true);
    }
    if (pressed && refused === null && !moved() && !unsaved() && lastSync?.allow_confirm && !inking) {
      confirmPress($("sync-glyph"));
    }
  } catch (e) {
    // a new try with nothing to save fails without a word: it was said when writing paused
    const later = right.state === "paused" && !moved();
    const cause = whyOf(e);
    why = cause;
    if (!moved()) {
      writeFailure = cause;
      viewer.write_failed(say(cause), !!viewer.changed_files().length || unsaved(), performance.now());
      scheduleWriteCheck();
      updateSync(true);
    }
    if (pressed || viewer.changed_files().length || !later) {
      if (later) tellPaused(!pressed, () => t.saving_failed_trying(cause()));
      else status(() => t.saving_failed(cause()), "problem", { about: "save", again: !pressed });
    }
  }
  afterEdit();
  await Promise.all(looks);
  return why;
}

// replaces one file of the folder; false, and nothing written, if oxnote.json does not fit or, for a log, the file is
// not as this page left it. `looks` gets what still has to end before the file is looked at again
/** @param {FileSystemDirectoryHandle} target
 * @param {string} path
 * @param {() => boolean} moved
 * @param {Promise<unknown>[]} looks */
async function writeFile(target, path, moved, looks) {
  const isLog = path.startsWith(viewer.own_log());
  let known = logFiles.get(path);
  let handle = known?.handle;
  if (!handle) {
    // the empty file would be there already
    if (!(await headerFits())) return false;
    const parts = path.split("/").slice(1); // the first part is the picked folder itself
    let dir = target;
    for (const p of parts.slice(0, -1)) dir = await dir.getDirectoryHandle(p, { create: true });
    handle = await dir.getFileHandle(parts.at(-1), { create: true });
  }
  if (moved()) return;
  // a log with only a new date is compared, and looked at again as that takes time
  const foreign = async () => {
    for (let i = 0; isLog && i < 5; i++) {
      const now = await handle.getFile();
      if (!known) return now.size > 0;
      if (asLeft(now, known)) return false;
      if (now.size !== known.size) return true;
      const bytes = await bytesOf(now).catch(() => null);
      if (!bytes) continue;
      if (moved() || !viewer.is_saved(path, bytes)) return true;
      known = dated(handle, now);
      logFiles.set(path, known);
    }
    return isLog;
  };
  // a file beside it, which takes its place with close()
  const beside = handle.createWritable();
  // said below, once it is waited for
  beside.catch(() => {});
  const giveUp = () => beside.then((w) => w.abort()).catch(() => {});
  /** @type {Uint8Array | null} */
  let bytes;
  try {
    // nothing is written for a log that has changed already. This wait also keeps the copy out of the log and the one
    // into the file in tasks of their own
    const changed = await foreign();
    // edits made while this writes stay unsaved: only these bytes count as saved
    bytes = moved() || changed ? null : viewer.file_bytes(path);
    const w = await beside;
    if (bytes) await w.write(bytes);
    // looked at as late as possible: what others write from here until close() is done is lost, and the notebook may
    // have another format by now
    const late = bytes && (await Promise.all([foreign(), headerFits().then((fits) => !fits)])).some(Boolean);
    if (!bytes || late || moved()) {
      await giveUp();
      return moved() || (!bytes && !changed) ? undefined : false;
    }
    await w.close();
  } catch (e) {
    await giveUp();
    // the log is gone
    if (e.name === "NotFoundError" && known) return false;
    throw e;
  }
  if (moved()) return;
  viewer.mark_saved(path, bytes.length);
  if (isLog) {
    // without its date, or changed already: the next save compares it
    const look = (file) => {
      const date = file?.size === bytes.length ? file.lastModified : NaN;
      if (!moved()) logFiles.set(path, { handle, size: bytes.length, date });
    };
    looks.push(handle.getFile().then(look, () => look(null)));
  }
  return true;
}

// the settings as this tab last saw them stored, and whether another tab's wait for the pen to lift
let seenSettings = "";
let takeLater = false;
let writeLater = false;
// what else of another tab waits for the pointer to lift
const deferred = [];
window.oxLater = (go) => (pointersDown.size > 0 ? deferred.push(go) : go());

function lifted() {
  if (pointersDown.size > 0) return;
  for (const go of deferred.splice(0)) go();
  if (writeLater) writeSettings();
  else if (takeLater) takeSettings();
}

function storedSettings() {
  try {
    return localStorage.getItem("oxnote-settings") ?? "";
  } catch {
    return "";
  }
}

// the pen presets, what touch does with a tool selected (`auto`: draws until a pen is seen, `draw`, `pan`) and whether
// a pen was seen, remembered in this browser
function loadSettings() {
  seenSettings = storedSettings();
  viewer.set_settings(seenSettings);
  touchButton(false);
  renderPressure();
}

// what changed in the settings shows, the language too
function settingsChanged() {
  oxLang.change(JSON.parse(viewer.settings()).language ?? "");
  penRow();
  touchButton();
  renderPressure();
  renderTouch();
}

// another tab stored something: taken over, but never under a stroke
function takeSettings() {
  const stored = storedSettings();
  if (!viewer || stored === seenSettings) return;
  takeLater = pointersDown.size > 0;
  if (takeLater) return;
  seenSettings = stored;
  // nothing: the storage was cleared
  if (stored) viewer.merge_settings(stored);
  else viewer.set_settings(stored);
  settingsChanged();
}

/** @param {string} tag */
function setLanguage(tag) {
  try {
    viewer?.set_language(tag);
  } catch {}
  oxLang.change(tag);
  viewer?.title_locale(lang());
  if (!viewer) return;
  if (!gone()) return saveSettings();
  // a crashed viewer writes no settings: the language is kept all the same
  try {
    const stored = JSON.parse(storedSettings() || "{}");
    localStorage.setItem("oxnote-settings", JSON.stringify({ ...stored, language: tag || undefined }));
  } catch {}
}

let settingsTimer = null;

// written after the input event that changed them
function saveSettings(firstPen = false) {
  if (firstPen === true) setTimeout(() => touchButton(false));
  else touchButton();
  settingsTimer ??= setTimeout(writeSettings);
}

// only what was changed here goes over what is stored: another tab's choices stay. `leaving`: there is no later
function writeSettings(leaving = false) {
  clearTimeout(settingsTimer);
  settingsTimer = null;
  const stored = storedSettings();
  const others = stored !== seenSettings;
  // writing takes the others' choices over, which waits for the lift
  writeLater = others && pointersDown.size > 0 && !leaving;
  if (writeLater) return;
  takeLater = false;
  const merged = viewer.merge_settings(stored);
  try {
    localStorage.setItem("oxnote-settings", merged);
    viewer.settings_stored();
    seenSettings = merged;
  } catch (e) {
    console.warn("settings not saved", e);
  }
  if (others) settingsChanged();
}

function touchButton(animate = true) {
  const tm = JSON.parse(viewer.touch_menu(lang()));
  const draws = tm.draws;
  const changed = lastTouchDraws !== null && lastTouchDraws !== draws;
  const move = animate && changed && !inking;
  lastTouchDraws = draws;
  morph($("touch-glyph"), TOUCH_ICONS[draws ? "draw" : "pan"], move ? MOTION.clickMs : 0, false);
  const button = $("touch");
  button.dataset.hint = tm.tooltip;
  button.dataset.mode = tm.mode;
  button.dataset.draws = String(draws);
  button.setAttribute("aria-label", tm.tooltip);
  button.setAttribute("aria-pressed", draws);
  button.classList.toggle("on", draws);
  if (menuAnchor() === button) renewMenu();
  renderTouch();
}

// a stroke is being drawn
let inking = false;

// what this file shows in words of its own; the rest of the page follows by itself
window.addEventListener("oxnote-language", () => {
  showAccess();
  displayed = null;
  // after a crash of the viewer, what needs it stays as it was
  try {
    updateSync(false);
    saveButton();
    if (viewer) {
      touchButton(false);
      penRow();
      afterEdit();
    }
  } catch (e) {
    console.warn("not said again in the new language", e);
  }
});

function beginStroke() {
  // The editor takes keyboard input immediately, even before the browser's mousedown moves focus.
  if (document.activeElement.closest("aside, nav")) focusPage();
  finishGlyph($("sync-glyph"));
  finishGlyph($("touch-glyph"));
  bars.gone();
}

// whether the browser says that it touches: a pen's button or eraser end can be pressed in the air
const touches = ({ pointerType, buttons, pressure }) =>
  pointerType === "touch" || (pointerType === "pen" ? !!(buttons & 1) || (buttons && pressure > 0) : !!(buttons & 5));
/** @param {PointerEvent} e */
const inAir = (e) => e.pointerType === "pen" && !touches(e);

// no key that is let go is seen any more: the tool that one lent goes
function keysLost() {
  viewer?.keys_lost();
  if (viewer && showTool()) redrawInput();
}

function input() {
  /** @type {HTMLElement} */
  const stage = $("stage");
  // a click on the page would take the focus off the text box's input; middle-click must not start autoscroll
  stage.addEventListener("mousedown", (e) => {
    if (viewer?.editing_text() || e.button === 1) e.preventDefault();
  });
  // any key, and any press outside the stage (toolbar, page list, panels, future buttons too), is the user's own action:
  // finger strokes before it are not a palm; captured before the element's own handler runs
  const own = (e) => {
    if (viewer && (e.type === "keydown" || !stage.contains(e.target))) viewer.keep_touch_strokes();
  };
  window.addEventListener("pointerdown", own, true);
  window.addEventListener("keydown", own, true);
  // Assistive activation can send a click without a preceding pointer or key event.
  window.addEventListener("click", own, true);
  $("touch").onclick = () => {
    closeMenu();
    dismissHint();
    viewer.toggle_touch();
    saveSettings();
  };
  // the tip of a pen or mouse that hovers over the page, where it would draw (the viewer knows); none for a finger,
  // with Ctrl (pans) or without the window's focus
  let focused = true;
  let hovers = false;
  let hoverType = "";
  const unhover = () => {
    if (hovers && viewer?.hover_end()) redraw();
    titleCursor = undefined;
    hovers = false;
    hoverType = "";
  };
  /** @param {PointerEvent} e */
  const hover = (e) => {
    // a hovering pen reports its side button or eraser end as pressed, without contact
    const lifted = e.pointerType === "pen" ? !touches(e) : !e.buttons;
    const over = e.target === stage || e.target === canvas;
    if (e.pointerType === "touch") return;
    const busy = pointersDown.busy;
    const onBar = lifted && over && !busy && bars.hover(e);
    if (onBar !== overBar) {
      overBar = onBar;
      showCursor();
    }
    if (!focused || !lifted || !over || busy || onBar || (e.pointerType !== "pen" && (e.ctrlKey || e.metaKey))) {
      return unhover();
    }
    const [x, y] = read(e, here);
    hovers = true;
    titleCursor = e.pointerType === "mouse" ? viewer.title_cursor(x, y) : undefined;
    hoverType = e.pointerType;
    if (viewer.hover(deviceOf(e), e.buttons, x, y)) redraw();
    showCursor();
  };
  // a pen without contact: a palm that drew before it came is dropped by the viewer
  /** @param {PointerEvent} e */
  const air = (e) => {
    const said = viewer.pen_hover(e.buttons, e.timeStamp);
    if (said & 1) saveSettings();
    if (said & 2) {
      pointersDown.palm();
      refusedFinger = null;
    }
    if (said & 6) afterEdit();
    else if (said & 8) showTool();
  };
  // no name for the first canvas here: this scope lives as long as the page and would keep its context
  canvas.addEventListener("webglcontextlost", (e) => canvas === e.target && onContextLost());
  window.addEventListener("focus", () => (focused = true));
  window.addEventListener("blur", () => {
    focused = false;
    unhover();
    if (viewer?.pen_leave()) showTool();
    keysLost();
  });
  window.addEventListener("keydown", (e) => (e.key === "Control" || e.key === "Meta") && hoverType !== "pen" && unhover(), true);
  stage.addEventListener("pointerenter", forgetRect);
  new MutationObserver(forgetRect).observe(document.documentElement, { attributeFilter: ["data-dock"] });
  stage.addEventListener("pointerdown", (e) => {
    if (!viewer) return;
    forgetRect();
    if (!pointersDown.busy && bars.press(e)) return stage.setPointerCapture(e.pointerId);
    if (inAir(e)) {
      air(e);
      hover(e);
      return pointersDown.near(e);
    }
    unhover();
    // a stroke during a fling or zoom draws where it touched
    viewer.stop_motion();
    const seen = viewer.pen_seen();
    const at = sample(e);
    const [x, y] = at;
    const ctrl = e.ctrlKey || e.metaKey;
    const typing = viewer.editing_text();
    const route = viewer.route_down(e.pointerId, deviceOf(e), x, y, e.timeStamp, e.button, ctrl, e.width, e.height);
    if (seen !== viewer.pen_seen()) saveSettings(true);
    // the press closed the text box, whatever else it does
    if (typing && !viewer.editing_text()) afterEdit();
    // a second finger, or a pen whose palm it was
    if (route === GESTURE || e.pointerType === "pen") refusedFinger = null;
    if (route === IGNORED) return;
    stage.setPointerCapture(e.pointerId);
    // a read-only notebook takes no edits (the pen does nothing there), but text in it can be selected
    const edits = route !== GESTURE && route !== PANS && selected >= 0;
    const reads = edits && viewer.selects_at(x, y);
    // the first of two fingers only moves the page: why it cannot draw is told once it lifts alone
    const waits = edits && !reads && viewer.editable() && e.pointerType === "touch" && !!pauseReason();
    if (waits) refusedFinger = e.pointerId;
    const draws = edits && (reads || (viewer.editable() && !waits && !paused()));
    pointersDown.begin(e, draws ? DRAWS : RESTS, at);
    if (route === GESTURE) afterEdit();
    if (!draws) return;
    beginStroke();
    viewer.pointer_down(deviceOf(e), e.buttons, ...at, e.shiftKey);
    afterEdit();
  });
  stage.addEventListener("pointermove", (e) => {
    if (!viewer || bars.move(e)) return;
    const contact = touches(e);
    const lifted = !contact && e.pointerType === "pen";
    if (lifted) air(e);
    hover(e);
    // a contact that grows into a palm stops drawing and panning
    if (e.pointerType === "touch" && viewer.touch_size(e.pointerId, e.width, e.height)) {
      pointersDown.grown(e.pointerId);
      refusedFinger = null;
      afterEdit();
    }
    if (lifted && e.buttons) return pointersDown.near(e);
    const events = e.getCoalescedEvents?.();
    const samples = events?.length ? events : [e];
    const draws = contact ? pointersDown.touch(e, () => sample(samples[0])) : 0;
    const [x, y] = read(e, here);
    if (viewer.route_move(e.pointerId, x, y, e.timeStamp)) redrawInput();
    if (!draws) return;
    // the first one can have begun the stroke
    for (let i = draws - 1, n = 0; i < samples.length; i++) {
      const place = samplePlace();
      read(samples[i], place, n++ * SAMPLE);
      if (n * SAMPLE < place.length && i < samples.length - 1) continue;
      viewer.pointer_moves(n, e.buttons, e.timeStamp);
      n = 0;
    }
    read(samples.at(-1), pointersDown.drawing.last);
    afterEdit();
  });
  window.addEventListener("pointermove", (e) => {
    if (touches(e)) return;
    bars.lifted(e.pointerId);
    pointersDown.hover(e);
  }, true);
  // no lift reaches a page that is hidden or frozen
  const allLost = () => {
    pointersDown.hide();
    unhover();
    if (viewer?.pen_leave()) showTool();
    keysLost();
    bars.leave();
    bars.cancel();
  };
  for (const type of ["visibilitychange", "freeze", "resume"]) document.addEventListener(type, allLost);
  window.addEventListener("pagehide", allLost);
  /** @param {PointerEvent} e */
  const up = (e) => {
    if (bars.release(e) || !viewer) return;
    if (refusedFinger === e.pointerId) {
      refusedFinger = null;
      if (e.type === "pointerup") paused();
    }
    const near = e.pointerType === "pen" && pointersDown.state(e.pointerId) === SILENT;
    const tapped = e.pointerType !== "pen" && e.type === "pointerup" && viewer.title_tap(e.pointerId, e.timeStamp);
    const said = viewer.lift(e.pointerId, deviceOf(e), e.buttons, e.timeStamp);
    if (tapped) afterEdit();
    // only a lifted finger flings, a cancelled one (the browser took the gesture) stops
    if (said & 1 && e.type === "pointerup") redrawInput();
    else if (said & 1) viewer.stop_motion();
    if (said & 2) showTool();
    pointersDown.up(e);
    // a button let go in the air; after a stroke the tip waits for the next move
    if (near && e.type === "pointerup" && !touches(e)) hover(e);
  };
  stage.addEventListener("pointerleave", (e) => {
    if (e.pointerType === "pen" && viewer?.pen_leave()) showTool();
    if (e.pointerType !== "touch") unhover();
    pointersDown.leave(e.pointerId);
    bars.leave();
  });
  stage.addEventListener("pointerup", up);
  stage.addEventListener("pointercancel", up);
  stage.addEventListener("pointercancel", unhover);
  // a pointer that lost its capture without an up (a capture that failed) must not keep the others out
  stage.addEventListener("lostpointercapture", (e) => {
    if (bars.release(e)) return;
    const had = e.pointerType === "pen" && !!pointersDown.state(e.pointerId);
    pointersDown.lost(e.pointerId);
    if (!had) return;
    if (hoverType === "pen") unhover();
    if (viewer?.pen_leave()) showTool();
  });
  // a touchpad pinch is a wheel event with ctrlKey set and no Ctrl key held
  let ctrlHeld = false;
  for (const type of ["keydown", "keyup"]) {
    window.addEventListener(type, /** @param {KeyboardEvent} e */ (e) => (ctrlHeld = e.ctrlKey), true);
  }
  window.addEventListener("blur", () => (ctrlHeld = false));
  // Shift and Ctrl change what the wheel does; any other key stops a glide or fling
  const modifiers = ["Shift", "Control", "Alt", "Meta"];
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") viewer?.text_ignore();
    if (!e.repeat && !modifiers.includes(e.key)) viewer?.stop_scroll();
  }, true);
  stage.addEventListener(
    "wheel",
    (e) => {
      if (!viewer) return;
      e.preventDefault();
      const dpr = window.devicePixelRatio || 1;
      const r = rectOf();
      const [x, y] = [(e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr];
      const zoom = e.ctrlKey || e.metaKey;
      const pinch = e.ctrlKey && !ctrlHeld;
      if (viewer.wheel(e.deltaX, e.deltaY, e.deltaMode, zoom, e.shiftKey, pinch, x, y, e.wheelDelta)) redraw();
    },
    { passive: false },
  );
  // a file dropped beside the page, or on a dialog, would take the browser away from here
  for (const type of ["dragover", "drop"]) {
    window.addEventListener(type, /** @param {DragEvent} e
     */ (e) => e.dataTransfer?.types.includes("Files") && e.preventDefault());
  }
  stage.addEventListener("dragover", (e) => e.preventDefault());
  stage.addEventListener("drop", async (e) => {
    e.preventDefault();
    // images and PDFs dropped on an editable notebook go onto the page; anything else opens as a notebook
    const files = [...e.dataTransfer.files];
    if (viewer?.editable() && files.length > 0 && files.every((f) => insertable.test(f.name))) {
      insert(files);
      return;
    }
    if (!e.dataTransfer.types.includes("Files")) return;
    const pick = ++picks;
    try {
      const dropped = await fromDrop([...e.dataTransfer.items]);
      if (pick === picks) open(dropped);
    } catch (err) {
      if (pick === picks) status(whyOf(err), "problem", { about: "open" });
    }
  });
  $("insert-file").onchange = (e) => {
    const files = [...e.target.files];
    e.target.value = "";
    insert(files);
  };
  $("pick-folder").onchange = (e) => open(fromInput(e.target));
  if (window.showDirectoryPicker) {
    // a folder picked this way can be written back (Chrome, Edge); the input above stays the fallback
    $("pick-folder").parentElement.onclick = async (e) => {
      e.preventDefault();
      try {
        const dir = await window.showDirectoryPicker({ mode: "readwrite" });
        await openFolder(dir);
      } catch (err) {
        if (err.name !== "AbortError") status(whyOf(err), "problem", { about: "open" });
      }
    };
  }
  for (const tool of tools) {
    $(`t-${tool}`).onclick = () => setTool(tool);
  }
  // Enter held on a button clicks it again and again
  let repeats = false;
  window.addEventListener("keydown", (e) => (repeats = e.repeat), true);
  for (const type of ["keyup", "pointerdown", "blur"]) window.addEventListener(type, () => (repeats = false), true);
  $("undo").onclick = () => {
    if (!repeats) {
      viewer.undo();
      afterEdit();
    } else if (viewer.queue_undo(true)) redrawInput();
  };
  $("redo").onclick = () => {
    if (!repeats) {
      viewer.redo();
      afterEdit();
    } else if (viewer.queue_redo(true)) redrawInput();
  };
  $("save").onclick = save;
  // a name that is being typed is to be saved, too
  window.addEventListener("input", saveButton);
  $("close-sync").onclick = () => showSync(false, true);
  $("sync-button").onclick = (e) => {
    if (!$("sync").hidden) {
      showSync(false, true);
    } else if (menuAnchor() === $("sync-button")) {
      closeMenu();
    } else {
      openSyncCard({ keyboard: e.detail === 0 });
    }
  };
  window.addEventListener("keydown", /** @param {KeyboardEvent & {target: HTMLElement}} e */ (e) => {
    if (e.defaultPrevented || e.isComposing) return;
    const everywhere = actionOf(e, "");
    if (everywhere === "Save") {
      // the question has its own answer for that
      if ($("ask").open) e.preventDefault();
      else act(everywhere, e);
      return;
    }
    if (everywhere === "Settings") {
      e.preventDefault();
      if (e.repeat) return;
      if (settingsOpen()) closeSettings();
      else if (!modalOpen()) showSettings();
      return;
    }
    const { target } = e;
    const field = target.matches("input:not([type=radio], [type=checkbox])");
    if (modalOpen()) {
      if (viewer && settingsOpen() && modalOpen() === $("settings") && !field) {
        const action = actionOf(e, "settings");
        if (actions[action]) act(action, e);
      }
      return;
    }
    if (!$("sync").hidden && e.key === "Escape" && target !== $("text-input")) {
      $("close-sync").click();
      return;
    }
    if (!viewer) return;
    const typing = viewer.editing_text();
    // the text box's textarea handles its own keys; until the next frame it has the focus of a box that is closed
    if (typing && target === $("text-input")) return;
    if (field) {
      const action = actionOf(e, "notebook");
      if (action === "NewPage" || action === "NewSubpage") act(action, e);
      return;
    }
    if (target instanceof HTMLInputElement || e.key === "Tab") return;
    const pressed = target.closest("button, label");
    if (pressed && (e.key === "Enter" || (e.key === " " && focusedByKey()))) return;
    const [list, sync] = [target.closest("#pane"), target.closest("#sync")];
    const place = typing ? "text" : list && focusedByKey() ? "list" : list || sync ? "panel" : "page";
    const action = actionOf(e, place);
    if (typing && !list && !sync) {
      // the focus went elsewhere with the box still open: the key and what follows go to the box
      $("text-input").focus({ preventScroll: true });
      return textKey(e);
    }
    if (action) act(action, e);
  });
  // The key that was pressed: Alt or Shift can make another one of it before it is let go
  /** @type {Map<string, string>} */
  const names = new Map();
  window.addEventListener("keydown", (e) => {
    if (!e.repeat) names.set(e.code, e.key);
    // that of a tool that is held types nothing either, in a text box that was opened with it
    if (!e.repeat || !viewer?.holds_key(names.get(e.code) ?? e.key)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
  window.addEventListener("keyup", (e) => {
    if (!viewer) return;
    const key = names.get(e.code) ?? e.key;
    names.delete(e.code);
    // it would press the button that was clicked last
    if (viewer.holds_key(key)) e.preventDefault();
    viewer.key_up(key, e.timeStamp);
    // a Mac tells of no other key that is let go while Cmd is held
    if (e.key === "Meta") viewer.keys_lost();
    if (showTool()) redrawInput();
  }, true);
  textInput();
  $("pick-files").onchange = (e) => open(fromInput(e.target));
  $("fit").onclick = () => {
    viewer?.fit_width();
    redrawInput();
  };
  document.addEventListener("visibilitychange", shownOrHidden);
  // what was on the canvas may be gone by then
  const back = () => {
    if (document.hidden || !viewer) return;
    if (pending) presenter.again(onFrame);
    redraw();
  };
  document.addEventListener("visibilitychange", back);
  window.addEventListener("pageshow", (e) => e.persisted && back());
  // the browser asks before it closes the tab: with the tab goes what is not saved, and the lock, while the file may
  // still be replaced
  window.addEventListener("beforeunload", (e) => {
    if (running || savingFor || (viewer && !gone() && unsaved())) e.preventDefault();
  });
  window.addEventListener("pagehide", () => (settingsTimer !== null || writeLater) && writeSettings(true));
  window.addEventListener("storage", (e) => {
    if (e.key === "oxnote-settings" || e.key === null) takeSettings();
    if (e.key === null || e.key.startsWith(seenKey(viewer?.notebook_id()))) {
      window.oxLater(() => {
        loadSeenConflicts(false);
        updateSync(true);
      });
    }
  });
  window.addEventListener("focus", takeSettings);
  document.addEventListener("visibilitychange", () => document.hidden || takeSettings());
  new ResizeObserver(() => viewer && resized()).observe(stage);
}

// a WebGPU that fails or never answers gives way to WebGL2, a WebGL2 that fails to the next one; each has a canvas of its
// own. A context that was lost is no reason to give up, as many as it takes
const START_MS = 10000;
const START_TRIES = 3;
const START_PAUSE_MS = [250, 8000];
async function newViewer() {
  let left = window.WebGL2RenderingContext ? START_TRIES : 1;
  let had = false;
  for (let gl = webgl, ms = START_PAUSE_MS[0]; ; gl = true) {
    const over = new AbortController();
    // the WebGL2 context the viewer draws with, also where it takes one for want of WebGPU
    let context = null;
    canvas.getContext = function (kind, ...a) {
      const got = HTMLCanvasElement.prototype.getContext.call(this, kind, ...a);
      if (kind === "webgl2") context = got;
      return got;
    };
    const made = Viewer.create(canvas, gl);
    let timer = 0;
    // a viewer that crashes over a lost context never answers
    const failed = new Promise((_, fail) => {
      canvas.addEventListener("webglcontextlost", () => fail(), over);
      if (!gl) timer = setTimeout(fail, START_MS);
    });
    try {
      const v = await Promise.race([made, failed]);
      if (!context?.isContextLost()) return v;
      throw undefined;
    } catch (e) {
      console.warn(`${gl ? "WebGL2" : "WebGPU"} does not start:`, e ?? "it is lost, or does not answer");
      made.then((v) => v.free(), () => {});
      if (gl && (context ? !context.isContextLost() : !had) && --left <= 0) throw e;
      had ||= !!context;
    } finally {
      clearTimeout(timer);
      over.abort();
      delete canvas.getContext;
    }
    if (gl || context) {
      await new Promise((done) => setTimeout(done, ms));
      ms = Math.min(ms * 2, START_PAUSE_MS[1]);
    }
    const next = canvas.cloneNode();
    canvas.replaceWith(next);
    canvas = next;
  }
}

async function main() {
  sturdyBuffers();
  sturdyContexts();
  const early = presenter.early();
  const wasm = await init({ module_or_path: window.wasmModule });
  memory = wasm.memory;
  installGlyphs(glyph_manifest());
  keysReady();
  layoutReady();
  listShortcuts();
  hintsInput({ stage: $("stage"), drags: () => pointersDown.size > 0 || bars.dragging() });
  $("build").textContent = `oxnote ${build_info()}`; // i18n-ok: build label
  [canvas.width, canvas.height] = presenter.size();
  try {
    viewer = await newViewer();
    viewer.title_locale(lang());
  } catch (e) {
    status(() => t.no_gpu(`${e}`));
    live($("hint"), () => t.cannot_draw);
    $("hint").hidden = false;
    return;
  }
  viewer.resize(...presenter.size());
  presenter.ready(early);
  // wheel glide, fling and animated zoom follow the system setting, also when it changes
  const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
  viewer.set_reduced_motion(motion.matches);
  motion.addEventListener("change", (e) => viewer.set_reduced_motion(e.matches));
  const backend = viewer.backend();
  status(() => t.ready(backend), "quiet");
  // Safari has no idle callbacks
  const idle = window.requestIdleCallback ?? ((then) => setTimeout(then, 300));
  idle(() => viewer.finish_late());
  $("hint").hidden = false;
  startWorker();
  typesWhile(() => {
    // what puts away the notice of a crashed viewer moves the focus, too
    try {
      return !!viewer?.editing_text();
    } catch {
      return false;
    }
  });
  input();
  loadSettings();
  // the page's own hook for tests: window.oxnote.open([{path, file}])
  window.oxnote = {
    open,
    viewer: () => viewer,
    setTool,
    // what an event of the pointer that draws does
    /** @param {number} x
     * @param {number} y
     * @param {number} pressure
     * @param {number} ms */
    moveTo(x, y, pressure, ms) {
      samplePlace().set([x, y, pressure, NaN, NaN, ms]);
      viewer.pointer_moves(1, 1, ms);
    },
    // the first numbers of the samples that `pointer_moves` gets
    movesX: (n) => Array.from({ length: n }, (_, i) => samplePlace()[i * SAMPLE]),
    pdfMode: () => (worker ? "worker" : "inline"),
    presenter,
    pdfLinesBytes: () => viewer.pdf_lines_bytes(),
    tilesInFlight: () => workerTickets.size,
    framePending: () => pending,
    // ends with the last save that was asked for
    saves: () => saving,
    save,
    // no frame asked for, Undo and Redo up to date, no page being laid out or waiting for a pause, no strokes being
    // made ready, no typed text to be written, no tile or asset under way
    quiet: () =>
      !(pending || historyDue || stepping || tickTimer || presenter.busy() || viewer.preparing() ||
        viewer.hits_waiting() || viewer.places_waiting()) &&
      workerTickets.size + assetReads + assetQueue.length === 0,
    tilesFromWorker: () => workerTiles,
    workerRestarts: () => workerRestarts,
    ticketsDropped: () => ticketsDropped,
    wasmBytes: () => wasm.memory.buffer.byteLength,
    assetsFetched: () => assetsFetched,
    assetReadsPeak: () => assetReadsPeak,
    // preview a sync state icon directly (for tests and visual checks)
    previewSyncState: (state, animate = true) => {
      const spec = SYNC_ICONS[state];
      if (!spec) return false;
      const move = animate && !inking;
      morph($("sync-glyph"), spec, move ? MOTION.stateChangeMs : 0, true);
      $("sync-button").dataset.state = state;
      return true;
    },
    confirmSync: () => {
      if (lastSync?.allow_confirm !== false && !inking) confirmPress($("sync-glyph"));
    },
  };
}

main().catch(window.oxFail);
