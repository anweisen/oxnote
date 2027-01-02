const { spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const assert = require("node:assert/strict");

const UNCHECKED = new Map();
// Files with single lines that are not checked: how many, and why.
const UNCHECKED_LINES = new Map([
  ["shell.js", [2, "the pairs of ids and signs are read as arrays of both"]],
]);
const sources = new Map();
for (const name of readdirSync("..").filter((name) => name.endsWith(".js"))) {
  const source = readFileSync("../" + name, "utf8");
  // the compiler does not care about the case
  assert.equal(/@ts-nocheck/i.test(source), UNCHECKED.has(name), name + ": check UNCHECKED");
  // this one would stay silent once the line below it is right
  assert(!/@ts-ignore/i.test(source), name + ": @ts-expect-error instead of @ts-ignore");
  const lines = source.match(/@ts-expect-error/gi)?.length ?? 0;
  assert.equal(lines, UNCHECKED_LINES.get(name)?.[0] ?? 0, name + ": check UNCHECKED_LINES");
  sources.set(name, source);
}
for (const [name, [, reason]] of UNCHECKED_LINES) assert(sources.has(name) && reason, name);
for (const [name, reason] of UNCHECKED) {
  assert(sources.has(name) && reason, name);
  assert(!["main.js", "shell.js", "tree.js"].includes(name) && !name.endsWith("-worker.js"), name);
}

// Both sides of the two channels use these types. The browser's postMessage accepts anything.
const messages = `
type BeatPayload = {frames: {count: number}, canvas: {canvas: OffscreenCanvas}, picture: {bitmap: ImageBitmap}};
type BeatMessage = {id: number, type: keyof BeatPayload | "beat"}
  & Partial<BeatPayload["frames"] & BeatPayload["canvas"] & BeatPayload["picture"]>;
type BeatAnswer = {frames: Promise<number[]>, canvas: void, picture: void, beat: Promise<void>};
type BeatReply = {id: number, value: number[] | void, error?: undefined}
  | {id: number, error: string, value?: undefined};
type TileRequest = {ticket: number, asset: string, index: number, scale: number,
  x: number, y: number, w: number, h: number};
type PdfRequest = {type: "open", asset: string, bytes: Uint8Array} | {type: "lines", asset: string, index: number}
  | ({type: "render"} & TileRequest);
type LinesReply<E> = {asset: string, index: number, lines: Float32Array | null, error?: E, fatal?: undefined};
type TileReply = {ticket: number, lines?: undefined, fatal?: undefined} & (
  {width: number, height: number, rgba: Uint8Array, error?: undefined}
  | {error: "not open" | "failed", rgba?: undefined, width?: undefined, height?: undefined});
type PdfReply<E = string> = LinesReply<E> | TileReply | {fatal: true, asset: string, error: E};
type Port<Out, In> = {
  postMessage(message: Out, transfer?: Transferable[]): void;
  onmessage: (event: MessageEvent<In>) => void;
};
`;

const browser = `
type Fields<T> = T extends unknown ? keyof T : never;
type Received<T, Keys extends PropertyKey = Fields<T>> =
  T extends unknown ? T & Partial<Record<Exclude<Keys, keyof T>, undefined>> : never;
// The page knows one reason by name. The others are no text to it, so a comparison with any other name is an error.
type PdfAnswer = PdfReply<"not open" | {anotherReason: string}>;
type ReceivedPdf = Received<PdfAnswer>;
type Channel<Out, In> = Port<Out, In> & Pick<Worker, "terminate" | "onerror"> & {
  onmessageerror: (event: ErrorEvent | MessageEvent<unknown>) => void;
};
interface BeatClient {
  stop(): void;
  waiting(): number;
  ask(type: "beat"): Promise<number[] | undefined>;
  ask<K extends keyof BeatPayload>(type: K, data: BeatPayload[K], transfer?: Transferable[]):
    Promise<number[] | undefined>;
}
type Viewer = import("pkg/oxnote_web.js").Viewer;
interface ListedFile { path: string; file?: File; handle?: FileSystemFileHandle; error?: string }
interface KnownFile { handle: FileSystemFileHandle; size?: number; date?: number }
interface HeaderFile extends KnownFile { path: string; bytes: Uint8Array; moved?: boolean }
// x, y, pressure, tilt, azimuth, time
type Sample = [number, number, number, number, number, number];
interface Contact {
  id: number;
  type: string;
  state: string | null;
  last: Sample | null;
  moved: number;
  how: {stroke: string, view: string} | null;
}
interface ContactsPage {
  stop(c: Contact, up?: PointerEvent): Contact["how"];
  free(c: Contact): void;
  moved(c: Contact): boolean;
  go(c: Contact, at: Sample, e: PointerEvent): string | null;
  changed(): void;
}
// TreeCommand of crates/oxnote-web/src/notebook.rs
type TreeCommand = {do: "new_page", after: string} | {do: "new_page", section: string} | {do: "new_subpage", of: string}
  | {do: "rename", id: string, name: string} | {do: "indent" | "outdent", id: string}
  | {do: "delete", id: string, expect?: string}
  | {do: "new_section", parent: string | null, after: string | null, name: string}
  | {do: "new_group", parent: string | null, name: string};
interface TreeFacts { pages: number; sections: number; strokes: number; revision: string }
type Words = string | (() => string);
// What main.js gives the shell, which hands it on to the settings.
interface ShellApp {
  open(): boolean;
  notebook(): number;
  editable(): boolean;
  page(): boolean;
  pageId(): string | null;
  refusal(): Words | null;
  refused(): boolean;
  treeEdit(command: TreeCommand): any;
  treeFacts(id: string): TreeFacts | null;
  named(): void;
  openPage(index: number): void;
  tool(): string;
  setTool(tool: string): void;
  canvas(): {editable: boolean, selection: boolean, undo: boolean, redo: boolean};
  deleteSelection(): void;
  typing(): boolean;
  boxText(): string | undefined;
  boxTarget(): string | undefined;
  boxCut(target: string): boolean;
  boxPaste(text: string, target: string): boolean;
  boxSelectAll(): void;
  boxEdits(): boolean;
  pickText(x: number, y: number, finger: boolean): boolean;
  pickOn(x: number, y: number): void;
  copy(text: string, done?: () => string): Promise<boolean>;
  mayHold(x: number, y: number): boolean;
  letGo(id: number): void;
  closePanels(): void;
  syncCard(at?: {keyboard?: boolean}): void;
  touchCard(at?: {keyboard?: boolean}): void;
  openSettings(category?: string): void;
  touchMode(): string;
  setTouchMode(mode: string): void;
  pressureOptions(): {name: string, on: boolean}[];
  choosePressure(name: string): void;
  about(): {renderer: string, facts: string};
  setLanguage(tag: string): void;
}
interface BarsApp {
  version(): number;
  extent(): string;
  opening(): boolean;
  rect(): DOMRect;
  scrollTo(x: number, y: number): unknown;
}
interface TreeActs {
  rename(id: string, name: string): any;
  add(item: any): void;
  edit(item: any): void;
  remove(item: any): void;
  chosen(): void;
  show(): void;
  ended(to?: any): void;
  lost(name: () => string, typed: string | null): void;
  missing(name: () => string): void;
  found(): void;
}
interface PresenterApp {
  viewer(): Viewer;
  Gpu: typeof import("pkg/oxnote_web.js").Gpu;
  canvas(): HTMLCanvasElement;
  stage: HTMLElement;
  webgl: boolean;
  frame(): void;
  due(): boolean;
  busy(): boolean;
  asks(): void;
  contextLost(): void;
  redraw(): void;
  resized(): void;
  swapped(next: HTMLCanvasElement, now: boolean, fits: boolean): void;
}
interface Window {
  oxLang: {lang(): string, [name: string]: any};
  oxText: any;
  oxLater: (run: () => void) => void;
  oxFail: (error: unknown) => void;
  oxnote: {viewer(): Viewer, [name: string]: unknown};
  wasmModule: Promise<WebAssembly.Module>;
  showDirectoryPicker(options?: object): Promise<FileSystemDirectoryHandle>;
}
declare const oxLang: Window["oxLang"];
interface Document {
  getElementsByName(name: "touch" | "language" | "theme" | "dock"): NodeListOf<HTMLInputElement>;
  querySelectorAll(selector: "header label" | "[data-icon]" | "[data-keys]" | "[data-action]"): NodeListOf<HTMLElement>;
}
interface EventTarget {
  closest: Element["closest"];
}
interface Storage { setItem(key: string, value: number): void }
interface Element {
  blur(): void;
  readonly dataset: DOMStringMap;
  setAttribute(name: string, value: boolean | number): void;
}
interface HTMLButtonElement { it?: unknown }
interface WheelEvent { readonly wheelDelta: number }
interface FileSystemWritableFileStream { write(data: Uint8Array): Promise<void> }
`;

function check(dir, project, bad) {
  const { status, stdout, stderr, error } = spawnSync(process.execPath, [
    join(__dirname, "node_modules/typescript/bin/tsc"), "--pretty", "false", "-p", project,
  ], { encoding: "utf8", cwd: dir });
  if (error) throw error;
  if (!bad) assert.equal(status, 0, stdout + stderr);
  else {
    assert.equal(status, 2, stdout + stderr);
    for (const part of bad) assert(stdout.includes(part), stdout);
    console.log("rejected", stdout.trim().split("\n")[0]);
  }
}

// Relative imports try the generated JS before any paths mapping. Give them only the declaration in a clean tree.
const dir = mkdtempSync(join(tmpdir(), "oxnote-types-"));
try {
  mkdirSync(join(dir, "test/types"), { recursive: true });
  mkdirSync(join(dir, "pkg"));
  copyFileSync("types/oxnote_web.d.ts", join(dir, "test/types/oxnote_web.d.ts"));
  // as TypeScript: a name that is not in the values is an error only there
  copyFileSync("../pkg/values.js", join(dir, "pkg/values.ts"));
  copyFileSync("tsconfig.json", join(dir, "test/tsconfig.json"));
  const write = (name, source) => writeFileSync(join(dir, name), source);
  write("pkg/oxnote_web.d.ts", 'export * from "pkg/oxnote_web.js"; export {default} from "pkg/oxnote_web.js";');
  write("test/messages.d.ts", messages);
  write("test/browser.d.ts", browser);
  // The shared wasm declaration also names the page-only canvas constructor.
  write("test/worker.d.ts", "type HTMLCanvasElement = never;");
  write("test/workers.json", JSON.stringify({
    extends: "./tsconfig.json",
    compilerOptions: { lib: ["esnext", "webworker"], moduleDetection: "force" },
    include: ["../*-worker.js", "messages.d.ts", "worker.d.ts"], exclude: [],
  }));
  const scopes = new Map();
  for (const [name, source] of sources) {
    const port = { "beat-worker.js": "BeatReply, BeatMessage", "pdf-worker.js": "PdfReply, PdfRequest" }[name];
    if (name.endsWith("-worker.js")) assert(port, name + ": missing worker message types");
    // Narrow the worker's global self only in the copy, without changing source line numbers.
    const scope = port ? `/** @type {Port<${port}>} */ const self = globalThis.self;` : "";
    scopes.set(name, scope);
    write(name, scope + source);
  }
  check(dir, "test/workers.json");
  check(dir, "test/tsconfig.json");
  for (const [name, from, to, code] of [
    ["main.js", "viewer.backend()", "viewer.no_such_method()", "TS2339"],
    ["main.js", "viewer.backend()", "viewer.backend(1)", "TS2554"],
    ["main.js", "route_down(e.pointerId, deviceOf(e),", "route_down(e.pointerId, e.pointerType,", "TS2345"],
    ["main.js", "e.deltaMode,", "e.deltaMod,", "TS2551"],
    ["main.js", 'type: "open", asset, bytes', 'type: "bad", asset, bytes', "TS2322"],
    ["main.js", 'if (error === "not open")', 'if (error === "not opened")', "TS2367"],
    ["main.js", "\n  boxCut: (target)", "\n  boxCuts: (target)", "TS2561"],
    ["main.js", "\n  named: saveButton,", "", "TS2741"],
    ["main.js", "\n  extent: () => viewer.view_extent(),", "", "TS2741"],
    ["shell.js", "app.boxCut(at)", "app.boxCuts(at)", "TS2551"],
    ["shell.js", '{ do: "indent",', '{ do: "move",', "TS2322"],
    ["settings.js", "app.touchMode()", "app.touchMod()", "TS2551"],
    ["scrollbars.js", "app.scrollTo(", "app.scrollsTo(", "TS2551"],
    ["hints.js", "MOTION.tooltipShowMs", "MOTION.tooltipShowsMs", "TS2551"],
    ["hints.js", "tips.due(t)", "tips.dues(t)", "TS2551"],
    ["tree.js", "act.rename(", "act.renam(", "TS2551"],
    ["beat-worker.js", "return at.slice(1).map((ms, i) => ms - at[i]);", "", "TS2322"],
  ]) {
    const source = sources.get(name);
    assert(source.includes(from), from);
    write(name, (scopes.get(name) ?? "") + source.replace(from, to));
    check(dir, name.endsWith("-worker.js") ? "test/workers.json" : "test/tsconfig.json", [name + "(", code]);
    write(name, (scopes.get(name) ?? "") + source);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
