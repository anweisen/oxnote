const { spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const assert = require("node:assert/strict");

const UNCHECKED = new Map();
const sources = new Map();
for (const name of readdirSync("..").filter((name) => name.endsWith(".js"))) {
  const source = readFileSync("../" + name, "utf8");
  assert.equal(source.includes("@ts-nocheck"), UNCHECKED.has(name), name + ": check UNCHECKED");
  sources.set(name, source);
}
for (const [name, reason] of UNCHECKED) {
  assert(sources.has(name) && reason, name);
  assert(!["main.js", "shell.js", "tree.js"].includes(name) && !name.endsWith("-worker.js"), name);
}

// Both sides of the two channels use these types. The browser's postMessage accepts anything.
const messages = `
type BeatPayload = {frames: {count: number}, canvas: {canvas: OffscreenCanvas}, picture: {bitmap: ImageBitmap}};
type BeatMessage = {id: number, type: keyof BeatPayload | "beat"}
  & Partial<BeatPayload["frames"] & BeatPayload["canvas"] & BeatPayload["picture"]>;
type BeatReply = {id: number, value: number[] | void, error?: undefined}
  | {id: number, error: string, value?: undefined};
type TileRequest = {ticket: number, asset: string, index: number, scale: number,
  x: number, y: number, w: number, h: number};
type PdfRequest = {type: "open", asset: string, bytes: Uint8Array} | {type: "lines", asset: string, index: number}
  | ({type: "render"} & TileRequest);
type LinesReply = {asset: string, index: number, lines: Float32Array | null, error?: string, fatal?: undefined};
type TileReply = {ticket: number, lines?: undefined, fatal?: undefined} & (
  {width: number, height: number, rgba: Uint8Array, error?: undefined}
  | {error: "not open" | "failed", rgba?: undefined, width?: undefined, height?: undefined});
type PdfReply = LinesReply | TileReply | {fatal: true, asset: string, error: string};
type Port<Out, In> = {
  postMessage(message: Out, transfer?: Transferable[]): void;
  onmessage: (event: MessageEvent<In>) => void;
};
`;

const browser = `
type Fields<T> = T extends unknown ? keyof T : never;
type Received<T, Keys extends PropertyKey = Fields<T>> =
  T extends unknown ? T & Partial<Record<Exclude<Keys, keyof T>, undefined>> : never;
type ReceivedPdf = Received<PdfReply>;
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
interface PresenterApp {
  viewer(): import("pkg/oxnote_web.js").Viewer;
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
  oxLang: any;
  oxText: any;
  oxLater: (run: () => void) => void;
  oxFail: (error: unknown) => void;
  oxnote: {viewer(): import("pkg/oxnote_web.js").Viewer, [name: string]: unknown};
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
  for (const [name, source] of sources) {
    const port = { "beat-worker.js": "BeatReply, BeatMessage", "pdf-worker.js": "PdfReply, PdfRequest" }[name];
    if (name.endsWith("-worker.js")) assert(port, name + ": missing worker message types");
    // Narrow the worker's global self only in the copy, without changing source line numbers.
    const scope = port ? `/** @type {Port<${port}>} */ const self = globalThis.self;` : "";
    write(name, scope + source);
  }
  check(dir, "test/workers.json");
  check(dir, "test/tsconfig.json");
  for (const [from, to, code] of [
    ["viewer.backend()", "viewer.no_such_method()", "TS2339"],
    ["viewer.backend()", "viewer.backend(1)", "TS2554"],
    ['type: "open", asset, bytes', 'type: "bad", asset, bytes', "TS2322"],
  ]) {
    const source = sources.get("main.js");
    assert(source.includes(from), from);
    write("main.js", source.replace(from, to));
    check(dir, "test/tsconfig.json", ["main.js(", code]);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
