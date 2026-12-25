// The web viewer's page: file picking, the tree, input on the canvas. Rendering and notebooks live in the wasm
// module (crates/oxnote-web), built into ./pkg by scripts/build-web.sh.
import init, { Viewer, build_info } from "./pkg/oxnote_web.js";

const $ = (id) => document.getElementById(id);
const canvas = $("canvas");
const status = (text) => ($("status").textContent = text);

let viewer = null;
let selected = -1;
let pending = false;
// whether that animation frame draws, and since when it is asked to
let due = false;
let asked = 0;
// the folder the open notebook was picked from with showDirectoryPicker, which saving writes into; null for a
// notebook opened any other way (dropped, file inputs), which has nowhere to save
let folder = null;
// the folder's log files as this page last read or wrote them, by path: {handle, size, date}
let logFiles = new Map();
// notebooks opened so far: a save in progress stops when this changes
let opens = 0;
// renders PDF tiles off this thread (null: inline in frame()); assets it has for the open notebook; tickets sent
let worker = null;
const workerAssets = new Set();
const workerTickets = new Map();
// PDFs whose rendering trapped the worker's wasm: their tiles fail from now on, they are never sent again
const failedAssets = new Set();
let workerTiles = 0;
let workerRestarts = 0;
// tickets still with the worker when another notebook opened (tests)
let ticketsDropped = 0;
// the open notebook folder's assets by path: read when a page needs them (viewer.take_asset_requests), not at open
let assetFiles = new Map();
let assetsFetched = 0;
// reads run at most this many at once, the rest wait in assetQueue: the bytes of one image page never pile up in
// the JS heap at once
const MAX_ASSET_READS = 4;
let assetQueue = [];
let assetReads = 0;
let assetReadsPeak = 0;

function size() {
  const dpr = window.devicePixelRatio || 1;
  const r = canvas.getBoundingClientRect();
  canvas.width = Math.max(1, Math.round(r.width * dpr));
  canvas.height = Math.max(1, Math.round(r.height * dpr));
  return dpr;
}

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
const pointersDown = new Set();
const steps = new MessageChannel();
let stepping = false;
// who waits for the page that is being opened
const arrivals = [];
steps.port1.onmessage = () => {
  stepping = false;
  const ms = strokesMs();
  if (ms) {
    afterFrame = false;
    viewer.hits_some(ms);
  } else if (viewer.preparing()) {
    if (viewer.prepare_some(pending ? PREPARE_BESIDE_FRAMES_MS : PREPARE_MS)) redraw();
  } else if (placesNow() && viewer.places_some(PREPARE_MS)) redraw();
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
  const first = !due;
  due = true;
  prepareMore();
  if (!first) return;
  asked = performance.now();
  nextFrame();
}

function nextFrame() {
  if (pending) return;
  pending = true;
  requestAnimationFrame(() => {
    pending = false;
    if (due) draw(performance.now() - asked);
    else sendInk();
  });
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
let toolCursor = "";
let contextLost = false;

function showCursor() {
  const cursor = !contextLost && viewer?.previewing() ? "none" : toolCursor;
  if ($("stage").style.cursor !== cursor) $("stage").style.cursor = cursor;
}

// a lost WebGPU device draws no more frames (the viewer says so)
window.addEventListener("oxnote-device-lost", showCursor);
// after a crash of the viewer every call fails, before a frame or a move could give the cursor back; after any other
// error the next one hides it again
for (const type of ["error", "unhandledrejection"]) {
  window.addEventListener(type, () => ($("stage").style.cursor = toolCursor));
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
  try {
    more = viewer.frame(document.timeline.currentTime ?? performance.now(), waited);
  } catch (e) {
    // the page stops drawing: the cursor must not stay hidden
    contextLost = true;
    showCursor();
    throw e;
  }
  showCursor();
  if (viewer.take_commands_ran()) afterEdit(false);
  if (worker) {
    sendLineRequests();
    sendTiles();
  }
  fetchAssets();
  syncAfterEdits();
  frameDrawn();
  // a queued key may have changed what needs the page laid out again
  prepareMore();
  if (more) redraw();
  else if (viewer.ink_waiting()) nextFrame();
  else restSoon();
}

// reads the assets the viewer asked for and hands them over; another notebook opened meanwhile gets nothing of it
function fetchAssets() {
  assetQueue.push(...JSON.parse(viewer.take_asset_requests()));
  while (assetReads < MAX_ASSET_READS && assetQueue.length > 0) readAsset(assetQueue.shift());
}

async function readAsset(path) {
  const file = assetFiles.get(path);
  const notebook = opens;
  assetsFetched++;
  assetReads++;
  assetReadsPeak = Math.max(assetReadsPeak, assetReads);
  try {
    if (!file) throw new Error("not in the folder");
    const bytes = new Uint8Array(await file.arrayBuffer());
    if (notebook === opens) viewer.provide_asset(path, bytes);
  } catch (e) {
    if (notebook === opens) viewer.asset_unavailable(path, e?.message || String(e));
  }
  assetReads--;
  if (notebook === opens) {
    syncStale = true;
    redraw();
  }
  fetchAssets();
}

// hands a PDF to the worker once per notebook; false while its bytes are not here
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
  for (const { asset, index } of JSON.parse(viewer.take_line_requests())) {
    if (failedAssets.has(asset)) viewer.set_pdf_lines(asset, index, new Float32Array());
    else if (openInWorker(asset)) worker.postMessage({ type: "lines", asset, index });
    else viewer.pdf_lines_later(asset, index);
  }
}

function linesDone({ lines, asset, index, error }) {
  if (error === "not open") {
    workerAssets.delete(asset);
    viewer.pdf_lines_later(asset, index);
    redraw();
  } else viewer.set_pdf_lines(asset, index, lines ?? new Float32Array());
}

// keeps the worker busy with the most urgent tiles the last frame was missing, with each PDF once per notebook
function sendTiles() {
  for (;;) {
    const jobs = JSON.parse(viewer.take_tile_requests());
    if (jobs.length === 0) return;
    for (const t of jobs) {
      if (failedAssets.has(t.asset)) {
        viewer.tile_failed(t.ticket);
        continue;
      }
      // not read yet: the tile waits for the bytes; not in the folder: its tiles fail as inline, instead of being
      // asked for again every frame
      if (!openInWorker(t.asset)) {
        viewer.tile_without_bytes(t.ticket, t.asset);
        continue;
      }
      workerTickets.set(t.ticket, t.asset);
      worker.postMessage({ type: "render", ...t });
    }
  }
}

function tileDone({ data }) {
  if (data.fatal) return workerTrapped(data.asset);
  if (data.lines !== undefined) return linesDone(data);
  const asset = workerTickets.get(data.ticket);
  workerTickets.delete(data.ticket);
  if (data.rgba) {
    workerTiles++;
    viewer.set_tile(data.ticket, data.width, data.height, data.rgba);
  } else if (data.error === "not open") {
    workerAssets.delete(asset);
    viewer.tile_unavailable(data.ticket);
  } else viewer.tile_failed(data.ticket);
  // the next one at once, not after the next frame
  sendTiles();
  redraw();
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

function select(index) {
  viewer.show_page(index);
  pageShown(index);
}

// the viewer has another page open
function pageShown(index) {
  showCursor();
  markSelected(index);
  redrawInput();
}

function markSelected(index) {
  selected = index;
  for (const el of $("tree").querySelectorAll(".page")) {
    el.classList.toggle("selected", Number(el.dataset.page) === index);
  }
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

// an asset arrived since the sync status was read
let syncStale = false;
// the operations the notebook had then
let syncOps = 0;

// the open side panel follows edits and arriving assets with the frame that shows them, but not while a stroke is drawn
function syncAfterEdits() {
  if ($("sync").hidden || inking || !(syncStale || viewer.op_count() !== syncOps)) return;
  updateSync();
}

// the sync status of the open notebook folder: the header button's label and, while open, the side panel's lines
// (none for OneNote files)
function updateSync() {
  const json = viewer?.sync_status();
  syncStale = false;
  syncOps = viewer?.op_count();
  const button = $("sync-button");
  button.hidden = !json;
  if (!json) {
    $("sync").hidden = true;
    return;
  }
  const s = JSON.parse(json);
  button.textContent = `Sync: ${s.summary}`;
  button.classList.toggle("warn", s.problems > 0);
  if ($("sync").hidden) return;
  $("sync-lines").replaceChildren(
    ...s.lines.map((line) => {
      const el = document.createElement("div");
      el.className = line.level;
      el.textContent = line.text;
      return el;
    }),
  );
}

function showSync(open) {
  if (open) showSettings(false, false);
  $("sync").hidden = !open;
  $("sync-button").classList.toggle("on", open);
  updateSync();
}

let settingsOpener = null;

function renderSettings() {
  if (!viewer) return;
  const options = JSON.parse(viewer.pressure_options());
  const container = $("pressure-options");
  const focused = container.contains(document.activeElement) ? document.activeElement.dataset.choice : null;
  const items = options.map((o, i) => {
    const el = document.createElement("button");
    el.type = "button";
    el.className = "setting-option";
    el.setAttribute("role", "radio");
    el.setAttribute("aria-checked", String(o.on));
    el.dataset.choice = o.name;
    el.classList.toggle("on", o.on);
    const head = document.createElement("span");
    head.className = "opt-head";
    const dot = document.createElement("span");
    dot.className = "opt-dot";
    dot.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.textContent = o.label;
    head.append(dot, label);
    const desc = document.createElement("span");
    desc.className = "opt-desc";
    desc.textContent = o.description;
    el.append(head, desc);
    const pick = (name) => {
      viewer.choose_response(name);
      saveSettings();
      renderSettings();
      redrawInput();
      container.querySelector(`[data-choice="${name}"]`)?.focus();
    };
    el.onclick = () => pick(o.name);
    el.onkeydown = (e) => {
      let next = null;
      if (e.key === "ArrowDown" || e.key === "ArrowRight") next = (i + 1) % options.length;
      else if (e.key === "ArrowUp" || e.key === "ArrowLeft") next = (i + options.length - 1) % options.length;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = options.length - 1;
      else if (e.key === "Enter" || e.key === " ") next = i;
      if (next === null) return;
      e.preventDefault();
      pick(options[next].name);
    };
    return el;
  });
  container.replaceChildren(...items);
  if (focused) container.querySelector(`[data-choice="${focused}"]`)?.focus();
}

function showSettings(open, restoreFocus = false, opener = null) {
  const panel = $("settings");
  const button = $("settings-button");
  if (open) {
    if (!$("sync").hidden) showSync(false);
    const active = opener ?? document.activeElement;
    settingsOpener = active instanceof HTMLElement && active !== document.body ? active : button;
    panel.hidden = false;
    button.classList.add("on");
    button.setAttribute("aria-expanded", "true");
    renderSettings();
    $("pressure-options").querySelector('[aria-checked="true"]')?.focus();
  } else {
    const wasOpen = !panel.hidden;
    panel.hidden = true;
    button.classList.remove("on");
    button.setAttribute("aria-expanded", "false");
    const back = settingsOpener;
    settingsOpener = null;
    if (wasOpen && restoreFocus) (back?.isConnected ? back : button).focus();
  }
}

// why an edit may not start, null if it may
const pauseReason = () => (viewer?.paused() ? (right.reason ?? viewer.paused()) : null);

// true (and says why, with the sync panel open) while another tab writes the notebook or this device's log cannot be
// read: an edit started now could not be saved, so it is refused before it starts
function paused() {
  const why = pauseReason();
  if (!why) return false;
  status(why);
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
let right = { state: "none", reason: null };
const hasLock = () => ["taking", "writing", "paused"].includes(right.state);
const mayStillWrite = () => ["writing", "paused"].includes(right.state);
const retries = { failed: awaitTurn, paused: () => save(false) };

// what failed is tried again only while this tab can be seen, with growing pauses (ms)
const firstPause = 1000;
const longestPause = 60000;
let pause = firstPause;
let retryTimer = null;

function setRight(state, reason = null) {
  right = { state, reason };
  clearTimeout(retryTimer);
  if (retries[state]) {
    retryTimer = setTimeout(tryAgain, pause);
    pause = Math.min(pause * 2, longestPause);
  } else if (state !== "taking") pause = firstPause;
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
  if (document.hidden) return awaitTurn();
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
const lockName = (notebook, device) => `oxnote ${notebook} ${device}`;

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

// begins an open: one still in progress ends, and what it handed to the viewer goes
function beginOpen() {
  viewer.drop_files("");
  openLocks = new Set();
  return openLocks;
}

// opens take their locks one after the other: a name asked for twice at once would seem to be another tab's
let locksTaken = Promise.resolve(null);
function takeLocks(header, mine) {
  locksTaken = locksTaken.catch(() => {}).then(() => (mine === openLocks ? locksFor(header, mine) : null));
  return locksTaken;
}

// takes the locks for the notebook with this oxnote.json, whose names go into `mine`: {notebook, devices, spare}, null
// without a notebook or without Web Locks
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
  setRight("taking", "this tab takes the notebook over, it reads what the other one wrote");
  try {
    await tendLocks();
    await followFolder(opened);
  } catch (e) {
    if (opened !== opens) return;
    // it has taken over, and something failed after that
    if (right.state !== "taking") return status(messageOf(e));
    const why = `read-only: no other tab writes this notebook, but its folder cannot be read now (${messageOf(e)})`;
    setRight("failed", why);
    status(`${why}, trying again`);
    return tendLocks();
  }
  if (opened !== opens) return;
  // the one that wrote went on under another id
  if (right.state === "reading") return awaitTurn();
  if (right.state === "paused") return status(`${pauseReason()}, trying again`);
  status("this tab writes the notebook now: the other one let go of it");
}

const unsaved = () => inking || viewer.unsaved();

// before another notebook opens, what is not saved of the open one is written into its own folder; `wanted` turns false
// when that open is given up. Returns why it is not saved, and whether something was written: the log is not as it was
// read any more then
async function saveEdits(wanted) {
  const start = filesSaved;
  let wrote = false;
  for (let w = 0; w < 5 && wanted() && (running?.notebook === opens || savingFor?.notebook === opens); w++) {
    status(`saving ${folder.name} before the other notebook opens...`);
    const active = running;
    const why = await saving;
    if (active?.wrote || filesSaved !== start) wrote = true;
    if (!wanted()) return { wrote, why: null };
    if (why && unsaved()) return { wrote, why };
  }
  // edits go on while it writes
  for (let i = 0; i < 5 && wanted() && unsaved(); i++) {
    // a stroke that cannot be saved goes on: the other notebook may not open
    if (!folder) return { wrote, why: "it was not opened from a folder this page may write to" };
    if (inking && mayStillWrite()) endStroke();
    status(`saving ${folder.name} before the other notebook opens...`);
    const why = await save(false);
    if (filesSaved !== start) wrote = true;
    if (why) return { wrote, why };
  }
  return { wrote: wrote || filesSaved !== start, why: wanted() && unsaved() ? "somebody still edits it" : null };
}

// files: [{path, file}] with paths relative to what was picked or dropped, or {path, error} for a file that could not
// be opened; dir: the folder handle they came from (showDirectoryPicker), which becomes the save target only if they
// open; locks: what takeLocks gave for it; stored: the installation as it was before the log was listed; mine: what
// beginOpen gave
async function open(files, dir = null, locks = null, stored = storedInstallation(), mine = null) {
  if (!viewer || files.length === 0) return;
  mine ??= beginOpen();
  const wanted = () => mine === openLocks;
  status(`reading ${files.length} files...`);
  const t0 = performance.now();
  // a notebook folder (the shortest path ending in oxnote.json) reads its assets on demand
  const root = rootOf(files);
  const lazy = new Map();
  const logs = new Map();
  const listed = [];
  for (const { path, file, handle, error } of files) {
    if (root !== undefined && !error && path.startsWith(`${root}assets/`)) {
      viewer.add_asset_meta(path, file.size);
      lazy.set(path, file);
    } else listed.push({ path, file, handle, error });
  }
  // a file that cannot be read (a cloud file not downloaded yet) is reported, the rest still opens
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
      else viewer.add_file(path, bytes);
    }
    return steady;
  };
  let steady = await readAll(listed);
  if (mine !== openLocks) return;
  // before the log is compared below: the notebook may be the same one
  let { wrote, why } = await saveEdits(wanted);
  if (wrote) steady = false;
  if (mine !== openLocks) return;
  let dropped = false;
  const keepOrDrop = () => {
    if (dropped || !unsaved()) return true;
    if (confirm(`Edits of the open notebook cannot be saved: ${why}. Open the other one and lose them?`)) {
      return (dropped = true);
    }
    viewer.drop_files("");
    status(`not opened: the open notebook has edits that are not saved (${why})`);
    if (!dir) settleLocks();
    return false;
  };
  // ask before re-listing the target folder when saving already failed
  if (why && !keepOrDrop()) return;
  // a save of another tab replaces the log and stores how far it goes: both have to be from before it or from after it
  try {
    for (let i = 0; i < 5 && dir && root !== undefined; i++) {
      const now = storedInstallation();
      if (steady && now === stored) break;
      stored = now;
      const again = await listLogs(dir, root);
      if (mine !== openLocks) return;
      if (!again.length && logs.size) throw new Error("the notebook's log is not in its folder any more");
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
  } catch (e) {
    if (mine !== openLocks) return;
    viewer.drop_files("");
    return status(`not opened: ${messageOf(e)}`);
  }
  if (!keepOrDrop()) return;
  try {
    viewer.set_installation(stored ?? undefined);
    if (locks) viewer.set_locks(JSON.stringify(locks), false);
    const rows = JSON.parse(viewer.open());
    forgetStroke();
    // without a folder to save into, nothing is written as this browser
    if (dir) storeInstallation(viewer.installation());
    folder = dir;
    opens++;
    pause = firstPause;
    rightFromStore();
    assetFiles = lazy;
    logFiles = logs;
    assetQueue = [];
    // a new notebook: the worker gets its PDFs again, replies to old tickets are ignored by the viewer
    workerAssets.clear();
    failedAssets.clear();
    ticketsDropped += workerTickets.size;
    workerTickets.clear();
    showTree(rows);
    $("hint").hidden = true;
    const pages = rows.filter((r) => r.page !== null).length;
    const ms = Math.round(performance.now() - t0);
    status(`${pages} pages, ${viewer.warnings()} warnings, opened in ${ms} ms | ${viewer.backend()}`);
    // another tab writes this notebook, or its log cannot be read
    if (right.state === "reading") status(pauseReason());
    if (right.state === "paused") status(`${pauseReason()}, trying again`);
    selected = -1;
    // it opened the first page already
    if (pages > 0) pageShown(0);
  } catch (e) {
    status(String(e));
  }
  const editable = viewer.editable();
  $("insert-file").disabled = !editable;
  $("insert").classList.toggle("off", !editable);
  updateSync();
  afterEdit();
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
async function insert(files) {
  if (!viewer?.editable() || paused()) return;
  const [notebook, page] = [opens, selected];
  for (const file of files) {
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      await pageHere();
      if (notebook !== opens || page !== selected) {
        status(`${file.name} not inserted: another page was opened`);
        break;
      }
      viewer.insert_file(file.name, bytes);
      status(`inserted ${file.name}`);
    } catch (e) {
      status(String(e));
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

// canvas pixel position, pressure (-1: none), tilt and azimuth (NaN: none), time
function sample(e) {
  const dpr = window.devicePixelRatio || 1;
  const r = canvas.getBoundingClientRect();
  const pressure = e.pointerType === "mouse" ? -1 : e.pressure;
  const pen = e.pointerType === "pen" && e.altitudeAngle !== undefined;
  const tilt = pen ? Math.PI / 2 - e.altitudeAngle : NaN;
  const azimuth = pen ? e.azimuthAngle : NaN;
  return [(e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr, pressure, tilt, azimuth, e.timeStamp];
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

function setTool(tool) {
  viewer?.set_tool(tool);
  penRow();
  toolCursor = tool === "hand" ? "grab" : tool === "text" ? "text" : "crosshair";
  if (viewer) showCursor();
  afterEdit();
}

// colour and width of the selected writing tool; empty for the others
function penRow() {
  const row = JSON.parse(viewer?.pen_row() ?? "null");
  const button = (kind, label, on, choose) => {
    const el = document.createElement("button");
    el.className = kind;
    el.title = label;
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
      const el = button("color", c.name.replace("_", " "), c.on, () => viewer.choose_color(c.name));
      el.dataset.choice = c.name;
      el.append(dot(0, c.css));
      items.push(el);
    }
    items.push(group());
    for (const w of row.widths) {
      const el = button("width", `${w.mm} mm`, w.on, () => viewer.choose_width(w.mm));
      el.dataset.choice = w.mm;
      el.append(dot(16 * w.dot));
      items.push(el);
    }
  }
  $("pen-row").replaceChildren(...items);
}

let tickTimer = null;
let holdTimer = null;

function afterEdit(requestDraw = true) {
  if (!viewer) return;
  // the eraser while the pen erases, else the selected tool
  const shown = viewer.shown_tool();
  for (const t of tools) $(`t-${t}`).classList.toggle("on", t === shown);
  const err = viewer.take_error();
  if (err) status(err);
  if (err && viewer.paused()) showSync(true);
  const n = viewer.changed_files().length;
  const label = n ? `Save (${n})` : "Save";
  // also a text that stays the same makes the browser paint, here with every move of a stroke
  if ($("save").textContent !== label) $("save").textContent = label;
  $("save").disabled = !n || !folder;
  // keys and IME input reach an open text box through the off-screen textarea
  const text = $("text-input");
  if (viewer.editing_text()) {
    if (document.activeElement !== text) text.focus({ preventScroll: true });
  } else if (document.activeElement === text) text.blur();
  // typed text is written after a pause in typing, which needs the editor clock to move
  if (viewer.needs_tick() && !tickTimer) {
    tickTimer = setTimeout(() => {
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

// shortcuts that work everywhere, also in an open text box (undo closes the box first); repeatable commands queue
// until the next animation frame so bursts coalesce into one canvas update and one redraw
function shortcut(e) {
  const mod = e.ctrlKey || e.metaKey;
  const key = e.key.toLowerCase();
  if (mod && key === "z") {
    if (e.shiftKey ? viewer.queue_redo(e.repeat) : viewer.queue_undo(e.repeat)) redrawInput();
    e.preventDefault();
    return true;
  }
  if (mod && key === "y") {
    if (viewer.queue_redo(e.repeat)) redrawInput();
    e.preventDefault();
    return true;
  }
  if (mod && key === "0") {
    viewer.queue_fit_width();
    e.preventDefault();
    redrawInput();
    return true;
  }
  if (mod && key === "s") {
    e.preventDefault();
    if (!e.repeat) save();
    return true;
  }
  return false;
}

let lastKeyRepeat = false;

function textKey(e) {
  lastKeyRepeat = e.repeat;
  if (!viewer || e.isComposing || shortcut(e)) return;
  if (viewer.queue_text_key(e.key, e.ctrlKey || e.metaKey, e.shiftKey, e.repeat)) {
    e.preventDefault();
    redrawInput();
  }
}

// the open text box: keys go to queue_text_key, typed and IME-committed text to queue_text_input, then the textarea
// is cleared
function textInput() {
  const text = $("text-input");
  let composing = false;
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
    if (s == null) return;
    e.clipboardData.setData("text/plain", s);
    e.preventDefault();
    afterEdit();
  });
  text.addEventListener("paste", (e) => {
    e.preventDefault();
    viewer?.text_paste(e.clipboardData.getData("text/plain"));
    afterEdit();
  });
}

// every file under `dir`, the files of one folder looked at together; without the folder `skip`. A path that is
// `known` is listed without a look at the file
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

const messageOf = (e) => e?.message || String(e);
const bytesOf = async (file) => new Uint8Array(await file.arrayBuffer());
const dated = (handle, file) => ({ handle, size: file.size, date: file.lastModified });
// there, but never as left: every look says again that it cannot be read
const unread = (handle) => ({ handle });
const asLeft = (file, known) => file.size === known?.size && file.lastModified === known.date;

// until no stroke is drawn and the page that was opened is there
async function idle() {
  for (;;) {
    if (inking) await new Promise((go) => setTimeout(go, 50));
    else if (viewer.opening()) await pageHere();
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
        if (!viewer.paused()) viewer.pause(messageOf(e));
        setRight("paused");
        updateSync();
      }
    }
    throw e;
  }
}

async function readNews(notebook) {
  const target = folder;
  const files = await fromDirectory(target, `${target.name}/`, null, assetFiles);
  const root = rootOf(files);
  if (root === undefined) throw new Error("the notebook is not in its folder any more");
  const [changed, logs, assets] = [[], new Map(), []];
  for (const { path, file, handle, error } of files) {
    if (path.startsWith(`${root}assets/`)) {
      if (file && !assetFiles.has(path)) assets.push({ path, file });
      continue;
    }
    if (!path.startsWith(`${root}log/`)) continue;
    if (!error && asLeft(file, logFiles.get(path))) {
      logs.set(path, logFiles.get(path));
      continue;
    }
    try {
      if (error) throw new Error(error);
      changed.push({ path, bytes: await bytesOf(file) });
      logs.set(path, dated(handle, file));
    } catch (e) {
      changed.push({ path, error: messageOf(e) });
      logs.set(path, unread(handle));
    }
  }
  const there = new Set(files.map((f) => f.path));
  await idle();
  if (notebook !== opens) return;
  for (const { path, bytes, error } of changed) {
    if (error) viewer.news_unreadable(path, error);
    else viewer.news_file(path, bytes);
  }
  for (const { path, file } of assets) {
    viewer.news_asset(path, file.size);
    assetFiles.set(path, file);
  }
  for (const path of logFiles.keys()) if (!there.has(path)) viewer.news_gone(path);
  const { rows, page, installation } = JSON.parse(viewer.follow(storedInstallation() ?? undefined));
  logFiles = logs;
  storeInstallation(installation);
  rightFromStore();
  if (running?.notebook === notebook) running.lock = ownLock();
  await tendLocks();
  if (notebook !== opens) return;
  showTree(rows);
  if (page === null && rows.some((r) => r.page !== null)) select(0);
  else markSelected(page ?? -1);
  updateSync();
  afterEdit();
}

// saves run one after the other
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

// writes the changed files (this device's log, new assets) back into the folder picked with showDirectoryPicker, if
// this tab may write there. `pressed`: somebody asked for it, else it is a new try while writing is paused, or another
// notebook is about to open. Returns, once it ends, why it failed
function save(pressed = true) {
  if (!viewer || !folder) return;
  const notebook = opens;
  const pending = { notebook };
  savingFor = pending;
  saving = saving.then(async () => {
    if (notebook !== opens) {
      if (savingFor === pending) savingFor = null;
      return;
    }
    try {
      // a tab that only reads says why
      if (!mayStillWrite()) return paused() ? pauseReason() : undefined;
      running = { notebook, lock: ownLock(), wrote: false };
      return await writeBack(notebook, pressed);
    } catch (e) {
      status(`saving failed: ${messageOf(e)}`);
      // it may have failed before it came to a new try
      if (right.state === "paused" && notebook === opens) setRight("paused", right.reason);
      return messageOf(e);
    } finally {
      running = null;
      if (savingFor === pending) savingFor = null;
      if (notebook !== opens) await tendLocks().catch(() => {});
    }
  });
  return saving;
}

async function writeBack(notebook, pressed) {
  // the notebook and folder this save is for: another one opened meanwhile gets nothing of it
  const moved = () => opens !== notebook;
  await pageHere();
  if (moved()) return;
  // what was typed into an open text box goes into the log first
  viewer.text_blur();
  const target = folder;
  let saved = 0;
  let why;
  const looks = [];
  try {
    const stored = storedInstallation();
    const lost = stored && stored !== lastStored && viewer.id_lost(stored);
    const waited = right.state === "paused";
    if (waited || lost) await followFolder(notebook);
    if (right.state === "paused") throw new Error(viewer.paused());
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
      if (round === 5) throw new Error("somebody else keeps changing this device's log, try again");
      await Promise.all(looks);
      await followFolder(notebook);
    }
    if (moved()) status("save stopped: another notebook was opened");
    else if (saved || pressed) status(`saved ${saved} files`);
    else if (waited) status("this device's log can be read again, edits go on");
    updateSync();
  } catch (e) {
    // a new try with nothing to save fails without a word: it was said when writing paused
    const later = right.state === "paused" && !moved();
    why = messageOf(e);
    if (pressed || viewer.changed_files().length || !later) {
      status(`saving failed: ${why}${later ? ", trying again" : ""}`);
    }
  }
  afterEdit();
  await Promise.all(looks);
  return why;
}

// replaces one file of the folder; false, and nothing written, if it is a log that is not as this page left it. `looks`
// gets what still has to end before the file is looked at again
async function writeFile(target, path, moved, looks) {
  const isLog = path.startsWith(viewer.own_log());
  let known = logFiles.get(path);
  let handle = known?.handle;
  if (!handle) {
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
  let bytes;
  try {
    // nothing is written for a log that has changed already. This wait also keeps the copy out of the log and the one
    // into the file in tasks of their own
    const changed = await foreign();
    // edits made while this writes stay unsaved: only these bytes count as saved
    bytes = moved() || changed ? null : viewer.file_bytes(path);
    const w = await beside;
    if (bytes) await w.write(bytes);
    // looked at as late as possible: what others write from here until close() is done is lost
    if (!bytes || (await foreign()) || moved()) {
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

// the pen presets, what touch does with a tool selected (`auto`: draws until a pen is seen, `draw`, `pan`) and whether
// a pen was seen, remembered in this browser
function loadSettings() {
  let json = "";
  try {
    json = localStorage.getItem("oxnote-settings") ?? "";
  } catch {}
  viewer.set_settings(json);
  touchButton();
  renderSettings();
}

let settingsTimer = null;

// written after the input event that changed them
function saveSettings() {
  touchButton();
  settingsTimer ??= setTimeout(writeSettings);
}

function writeSettings() {
  clearTimeout(settingsTimer);
  settingsTimer = null;
  try {
    localStorage.setItem("oxnote-settings", viewer.settings());
  } catch (e) {
    console.warn("settings not saved", e);
  }
}

function touchButton() {
  const draws = viewer.touch_draws();
  $("touch").textContent = draws ? "Touch: draw" : "Touch: pan";
  $("touch").classList.toggle("on", draws);
}

// a stroke is being drawn, and what ends it as a lift does
let inking = false;
let endStroke = () => {};
// a pointer that is still down draws nothing in the notebook that opened meanwhile
let forgetStroke = () => {};

function input() {
  const stage = $("stage");
  // the pointer that started the stroke or view drag; the router (`viewer.route_*`) keeps others out until it lifts,
  // lets a pen take over from a palm, pans with the hand, Ctrl or the middle button, and turns fingers into pan and
  // zoom once a pen was seen
  let active = null;
  // a click on the page would take the focus off the text box's input; middle-click must not start autoscroll
  stage.addEventListener("mousedown", (e) => {
    if (viewer?.editing_text() || e.button === 1) e.preventDefault();
  });
  // any press or key outside the stage (toolbar, page list, panels, future buttons too) is the user's own action:
  // finger strokes before it are not a palm; captured before the element's own handler runs
  const own = (e) => {
    if (viewer && !stage.contains(e.target)) viewer.keep_touch_strokes();
  };
  window.addEventListener("pointerdown", own, true);
  window.addEventListener(
    "pointerdown",
    (e) => {
      if (!$("settings").hidden && !$("settings").contains(e.target) && !$("settings-button").contains(e.target)) {
        showSettings(false, false);
      }
    },
    true,
  );
  window.addEventListener("keydown", own, true);
  // Assistive activation can send a click without a preceding pointer or key event.
  window.addEventListener("click", own, true);
  $("touch").onclick = () => {
    viewer.set_touch_mode(viewer.touch_draws() ? "pan" : "draw");
    saveSettings();
  };
  // holding a pen or finger still snaps the stroke: no menu for the long press
  stage.addEventListener("contextmenu", (e) => {
    if (inking || e.pointerType === "pen" || e.pointerType === "touch") e.preventDefault();
  });
  // the tip of a pen or mouse that hovers over the page, where it would draw (the viewer knows); none for a finger,
  // with Ctrl (pans) or without the window's focus
  let focused = true;
  const unhover = () => {
    if (viewer?.hover_end()) redraw();
  };
  const hover = (e) => {
    // a hovering pen reports its side button or eraser end as pressed, but no pressure
    const lifted = !e.buttons || (e.pointerType === "pen" && e.pressure === 0);
    const over = e.target === stage || e.target === canvas;
    if (e.pointerType === "touch") return;
    if (!focused || !lifted || !over || active || e.ctrlKey || e.metaKey) return unhover();
    const [x, y] = sample(e);
    if (viewer.hover(e.pointerType === "pen" && e.buttons & 32 ? "eraser" : e.pointerType, x, y)) redraw();
    showCursor();
  };
  canvas.addEventListener("webglcontextlost", () => {
    contextLost = true;
    showCursor();
  });
  window.addEventListener("focus", () => (focused = true));
  window.addEventListener("blur", () => {
    focused = false;
    unhover();
    viewer?.cancel_all_key_repeats();
  });
  window.addEventListener("keydown", (e) => (e.key === "Control" || e.key === "Meta") && unhover(), true);
  stage.addEventListener("pointerdown", (e) => {
    if (!viewer) return;
    unhover();
    // a stroke during a fling or zoom draws where it touched
    viewer.stop_motion();
    const seen = viewer.pen_seen();
    const [x, y] = sample(e);
    const ctrl = e.ctrlKey || e.metaKey;
    const route = viewer.route_down(e.pointerId, e.pointerType, x, y, e.timeStamp, e.button, ctrl, e.width, e.height);
    if (seen !== viewer.pen_seen()) saveSettings();
    if (route === "ignore") return;
    stage.setPointerCapture(e.pointerId);
    pointersDown.add(e.pointerId);
    if (route === "gesture") {
      // a second finger: the viewer dropped what the first one began to draw, the two move the page
      if (active) {
        active = null;
        inking = false;
        afterEdit();
      }
      return;
    }
    // a palm stroke that landed before the pen was dropped by the viewer; a mouse stroke ends
    if (route === "cancel") inking = false;
    if (route === "end") end(false, e.timeStamp);
    active = { id: e.pointerId, type: e.pointerType };
    // `pan`: the router drags the view; a read-only notebook takes no edits (the pen does nothing there)
    if (route === "pan" || !viewer.editable() || paused()) return;
    inking = true;
    const eraser = e.pointerType === "pen" && (e.buttons & 32 || e.button === 5);
    viewer.pointer_down(eraser ? "eraser" : e.pointerType, ...sample(e));
    afterEdit();
  });
  stage.addEventListener("pointermove", (e) => {
    if (!viewer) return;
    if (e.pointerType === "pen" && !e.buttons) {
      // a palm that drew before the pen came is dropped by the viewer
      const hover = viewer.pen_hover(e.timeStamp);
      if (hover.includes("first")) saveSettings();
      if (hover.includes("cancel") && active?.type === "touch") {
        active = null;
        inking = false;
      }
      if (hover.includes("cancel") || hover.includes("retract")) afterEdit();
    }
    hover(e);
    // a contact that grows into a palm stops drawing and panning
    if (e.pointerType === "touch" && viewer.touch_size(e.pointerId, e.width, e.height) && e.pointerId === active?.id) {
      active = null;
      inking = false;
      afterEdit();
    }
    const [x, y] = sample(e);
    const route = viewer.route_move(e.pointerId, x, y, e.timeStamp);
    if (route === "view") redrawInput();
    if (route !== "pointer" || e.pointerId !== active?.id || !inking) return;
    for (const c of e.getCoalescedEvents?.() ?? [e]) viewer.pointer_move(...sample(c));
    afterEdit();
  });
  const end = (cancel = false, t = NaN) => {
    active = null;
    if (inking) {
      inking = false;
      if (cancel) viewer.pointer_cancel();
      else viewer.pointer_up(t);
      afterEdit();
    }
  };
  endStroke = end;
  forgetStroke = () => {
    active = null;
    inking = false;
  };
  const lifted = (e) => {
    if (pointersDown.delete(e.pointerId) && viewer) prepareMore();
  };
  const up = (e) => {
    lifted(e);
    const route = viewer?.route_up(e.pointerId, e.timeStamp);
    if (route === "release") {
      // only a lifted finger flings, a cancelled one (the browser took the gesture) stops
      if (e.type === "pointerup") redrawInput();
      else viewer.stop_motion();
    }
    if (route === "pointer" && e.pointerId === active?.id) end(e.type === "pointercancel", e.timeStamp);
  };
  stage.addEventListener("pointerleave", (e) => {
    if (e.pointerType === "pen") viewer?.pen_leave();
    if (e.pointerType !== "touch") unhover();
  });
  stage.addEventListener("pointerup", up);
  stage.addEventListener("pointercancel", up);
  stage.addEventListener("pointercancel", unhover);
  // a pointer that lost its capture without an up (a capture that failed) must not keep the others out
  stage.addEventListener("lostpointercapture", up);
  // a touchpad pinch is a wheel event with ctrlKey set and no Ctrl key held
  let ctrlHeld = false;
  for (const type of ["keydown", "keyup"]) {
    window.addEventListener(type, (e) => (ctrlHeld = e.ctrlKey), true);
  }
  window.addEventListener("blur", () => (ctrlHeld = false));
  // Shift and Ctrl change what the wheel does; any other key stops a glide or fling
  const modifiers = ["Shift", "Control", "Alt", "Meta"];
  window.addEventListener("keydown", (e) => !e.repeat && !modifiers.includes(e.key) && viewer?.stop_scroll(), true);
  stage.addEventListener(
    "wheel",
    (e) => {
      if (!viewer) return;
      e.preventDefault();
      const dpr = window.devicePixelRatio || 1;
      const r = canvas.getBoundingClientRect();
      const [x, y] = [(e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr];
      const zoom = e.ctrlKey || e.metaKey;
      const pinch = e.ctrlKey && !ctrlHeld;
      if (viewer.wheel(e.deltaX, e.deltaY, e.deltaMode, zoom, e.shiftKey, pinch, x, y, e.wheelDelta)) redraw();
    },
    { passive: false },
  );
  stage.addEventListener("dragover", (e) => e.preventDefault());
  stage.addEventListener("drop", async (e) => {
    e.preventDefault();
    // images and PDFs dropped on an editable notebook go onto the page; anything else opens as a notebook
    const files = [...e.dataTransfer.files];
    if (viewer?.editable() && files.length > 0 && files.every((f) => insertable.test(f.name))) {
      insert(files);
      return;
    }
    open(await fromDrop([...e.dataTransfer.items]));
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
        if (err.name !== "AbortError") status(String(err));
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
  $("sync-button").onclick = () => showSync($("sync").hidden);
  $("settings-button").onclick = () => showSettings($("settings").hidden, true, $("settings-button"));
  window.addEventListener("keydown", (e) => {
    if (!$("settings").hidden && e.key === "Escape") {
      e.preventDefault();
      showSettings(false, true);
      return;
    }
    // the text box's textarea handles its own keys
    if (!viewer || e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
    if ((e.ctrlKey || e.metaKey) && e.key === "," && !e.repeat) {
      e.preventDefault();
      showSettings($("settings").hidden, true);
      return;
    }
    if (!$("settings").hidden && $("settings").contains(e.target)) return;
    if (viewer.editing_text()) {
      // the focus went elsewhere (a toolbar button) with the box still open: the key and what follows go to the box
      $("text-input").focus({ preventScroll: true });
      textKey(e);
      return;
    }
    if (shortcut(e)) return;
    if (e.key === "Delete" || e.key === "Backspace") {
      viewer.queue_delete_selection(e.repeat);
      e.preventDefault();
      redrawInput();
    }
  });
  window.addEventListener("keyup", (e) => viewer?.cancel_key_repeats(e.key));
  textInput();
  $("pick-files").onchange = (e) => open(fromInput(e.target));
  $("fit").onclick = () => {
    viewer?.fit_width();
    redrawInput();
  };
  document.addEventListener("visibilitychange", shownOrHidden);
  // the browser asks before it closes the tab: with the tab goes what is not saved, and the lock, while the file may
  // still be replaced
  window.addEventListener("beforeunload", (e) => (running || savingFor || (viewer && unsaved())) && e.preventDefault());
  window.addEventListener("pagehide", () => settingsTimer !== null && writeSettings());
  new ResizeObserver(() => {
    if (!viewer) return;
    const dpr = size();
    viewer.resize(canvas.width, canvas.height, dpr);
    // a new size clears the canvas: drawn here, before the browser paints, or it shows blank until the next frame
    draw(0);
  }).observe(stage);
}

async function main() {
  const wasm = await init({ module_or_path: fetch(new URL("./pkg/oxnote_web_bg.wasm", import.meta.url), { cache: "no-cache" }) });
  $("build").textContent = `oxnote ${build_info()}`;
  size();
  try {
    // ?webgl forces WebGL2 (a broken WebGPU, tests)
    viewer = await Viewer.create(canvas, new URLSearchParams(location.search).has("webgl"));
  } catch (e) {
    status(`no WebGPU or WebGL2: ${e}`);
    return;
  }
  viewer.resize(canvas.width, canvas.height, window.devicePixelRatio || 1);
  // wheel glide, fling and animated zoom follow the system setting, also when it changes
  const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
  viewer.set_reduced_motion(motion.matches);
  motion.addEventListener("change", (e) => viewer.set_reduced_motion(e.matches));
  status(`ready | ${viewer.backend()}`);
  startWorker();
  input();
  loadSettings();
  // the page's own hook for tests: window.oxnote.open([{path, file}])
  window.oxnote = {
    open,
    viewer: () => viewer,
    setTool,
    pdfMode: () => (worker ? "worker" : "inline"),
    pdfLinesBytes: () => viewer.pdf_lines_bytes(),
    tilesInFlight: () => workerTickets.size,
    framePending: () => pending,
    // ends with the last save that was asked for
    saves: () => saving,
    // no frame asked for, no page being laid out or waiting for a pause, no strokes being made ready, no typed text to be
    // written, no tile or asset under way
    quiet: () =>
      !(pending || stepping || tickTimer || viewer.preparing() || viewer.hits_waiting() || viewer.places_waiting()) &&
      workerTickets.size + assetReads + assetQueue.length === 0,
    tilesFromWorker: () => workerTiles,
    workerRestarts: () => workerRestarts,
    ticketsDropped: () => ticketsDropped,
    wasmBytes: () => wasm.memory.buffer.byteLength,
    assetsFetched: () => assetsFetched,
    assetReadsPeak: () => assetReadsPeak,
  };
}

main();
