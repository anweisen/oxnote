// Work budgets of the web host (M19-6): what the app around the canvas does for each action, counted by the viewer, on
// a small page and on one with much ink, both with a PDF page and a picture. `smoke.js` runs them;
// `crates/oxnote-canvas/tests/budgets.rs` has the canvas on every kind of page.

const crypto = require("node:crypto");
// for screenshots that compare the page: without the notices and scroll bars that lie over it
const PAGE_ONLY = "#over { opacity: 0 !important }";

const PICTURE = { x: 330, y: 120, width: 100, height: 60 };
const LARGE_COPIES = 60;
// blocks of 20 strokes: what one task lays out is a small part of it
const STEPS_COPIES = 60;
// more ink than some frames may send
const SENT_COPIES = 240;

// ops that add the pages, and the picture's bytes; `ink` and `pdf` are blocks of the notebook, so that strokes and
// pages are encoded as the store does
function budgetPages({ ink, pdf, png }) {
  const ops = [];
  const push = (op) => ops.push(JSON.stringify({ seq: ops.length + 1, clock: 3_000_000 + ops.length, time: 0, op }));
  const hash = crypto.createHash("sha256").update(png).digest("hex");
  const picture = crypto.randomUUID();
  push({
    type: "add_asset",
    asset: { id: picture, hash: `sha256:${hash}`, size: png.length, media_type: "image/png" },
  });
  const section = crypto.randomUUID();
  push({ type: "create_section", id: section, pos: "a9", name: "Budgets" });
  for (const [title, copies, times] of [
    ["Budget small", 1, 1],
    ["Budget large", LARGE_COPIES, 1],
    ["Budget steps", STEPS_COPIES, 20],
    ["Budget sent", SENT_COPIES, 20],
  ]) {
    const page = crypto.randomUUID();
    push({ type: "create_page", id: page, section, pos: `a${ops.length}`, title });
    const block = (pos, position, content) =>
      push({ type: "create_block", page, pos, block: { id: crypto.randomUUID(), position, content } });
    block("a0", { x: 0, y: 700 }, pdf.content);
    for (let i = 0; i < copies; i++) {
      const strokes = Array(times).fill(ink.content.strokes).flat().map((s) => ({ ...s, id: crypto.randomUUID() }));
      const pos = `b${String(i).padStart(3, "0")}`;
      block(pos, { x: 40 + (i % 4) * 150, y: 420 + Math.floor(i / 4) * 160 }, { kind: "ink", strokes });
    }
    const { x, y, width, height } = PICTURE;
    block("c000", { x, y }, { kind: "image", asset: picture, size: { width, height } });
  }
  return { log: `${ops.join("\n")}\n`, asset: { path: `assets/${hash.slice(0, 2)}/${hash}`, bytes: [...png] } };
}

// no frame asked for, no tile or asset under way: what is on screen stays
async function quiet(page) {
  await page.waitForFunction(() => window.oxnote.quiet(), null, { polling: 10, timeout: 30000 });
}

const NAMES = ["frames", "redraws", "patches", "prepares", "geometry"];

// what `action` costs until the page is quiet, and the frames drawn after that
async function cost(page, action) {
  const read = () =>
    page.evaluate(() => {
      const v = window.oxnote.viewer();
      return [window.__frames, v.page_renders(), v.page_patches(), v.prepares(), v.geometry_bytes()];
    });
  await quiet(page);
  const before = await read();
  await action();
  await quiet(page);
  const after = await read();
  await page.waitForTimeout(60);
  const rest = await read();
  const of = Object.fromEntries(NAMES.map((n, i) => [n, after[i] - before[i]]));
  return { ...of, rest: rest[0] - after[0] };
}

async function hostBudgets(page, check, cdp) {
  await page.evaluate(() => {
    const v = window.oxnote.viewer();
    const frame = v.frame.bind(v);
    window.__frames = 0;
    v.frame = (...a) => (window.__frames++, frame(...a));
    v.pace_tip(false);
  });
  for (const title of ["Budget small", "Budget large"]) {
    const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
    await row(title).click();
    await quiet(page);
    // of the ink of the page
    const coarse = title === "Budget small" ? 32 * 1024 : 1200 * 1024;
    const run = async (name, most, least, action) => {
      const c = await cost(page, action);
      const over = NAMES.filter((n) => c[n] > (most[n] ?? 0));
      const under = Object.entries(least).filter(([n, v]) => c[n] < v);
      const text = NAMES.filter((n) => c[n] > 0).map((n) => `${n} ${c[n]}`).join(", ");
      check(
        over.length + under.length === 0 && c.rest <= (most.rest ?? 0),
        `web budget (${title}, ${name}): ${text || "nothing"}` +
          over.map((n) => `; ${n} over ${most[n] ?? 0}`).join("") +
          under.map(([n, v]) => `; ${n} under ${v}`).join("") +
          (c.rest > 0 ? `; ${c.rest} frames at rest` : ""),
      );
    };
    const tool = (name) => page.evaluate((t) => window.oxnote.setTool(t), name);
    const box = await page.locator("#canvas").boundingBox();
    // page points to window pixels
    const at = async (x, y) => {
      const s = await page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
      const k = (s.zoom * 96) / 72;
      return [box.x + (x - s.x) * k, box.y + (y - s.y) * k];
    };
    const [x, y] = await at(60, 200);
    const move = async (points) => {
      for (const [px, py] of points) {
        await page.mouse.move(px, py);
        await quiet(page);
      }
    };
    const line = (n, y0) => Array.from({ length: n }, (_, i) => [x + (i + 1) * 8, y0 + (i % 2) * 4]);

    // the first thing done on a page that was opened does not prepare it once more
    await run("tool", { frames: 2, redraws: 1 }, {}, () => tool("lasso"));
    for (const name of ["pen", "pencil", "marker", "eraser", "lasso"]) {
      await tool(name);
      await page.mouse.move(x, y);
      await run(`hover ${name}`, { frames: 8 }, { frames: 1 }, () => move(line(8, y)));
    }

    // the first stroke of a tool starts a new layer
    for (const [name, dy] of [["pen", 0], ["marker", 50]]) {
      await tool(name);
      const y0 = y + dy;
      await page.mouse.move(x, y0);
      await page.mouse.down();
      await move(line(6, y0));
      await page.mouse.up();
      await page.mouse.move(x, y0 + 20);
      await page.mouse.down();
      // two more than moves, for the timer that snaps a stroke held still; on a slow machine it fires only at the lift
      const [patches, snapped] = name === "pen" ? [0, 0] : [12, 1];
      await run(`${name} write`, { frames: 12, patches, rest: 1 }, { frames: 1 }, () => move(line(10, y0 + 20)));
      await run(`${name} lift`, { frames: 2, redraws: 1, patches: snapped }, { redraws: 1 }, () => page.mouse.up());
    }

    await tool("text");
    // each key lays out only the text box; what is sent of it is the frame around an empty one
    await run("text click", { frames: 20, redraws: 3, geometry: 1024 }, { redraws: 1 }, async () =>
      page.mouse.click(...(await at(60, 330))),
    );
    // once more when the text is written, with a frame every 100 ms until then
    await run("text keys", { frames: 20, redraws: 5, geometry: 1024 }, { redraws: 1 }, () =>
      page.keyboard.type("box"),
    );
    await page.keyboard.press("Escape");

    await tool("eraser");
    await page.mouse.move(x + 40, y - 20);
    await run("erase", { frames: 12, redraws: 2 }, { redraws: 1 }, async () => {
      await page.mouse.down();
      await move(Array.from({ length: 8 }, (_, i) => [x + 40, y - 20 + i * 3]));
      await page.mouse.up();
    });
    await run("undo", { frames: 2, redraws: 2 }, { redraws: 1 }, () => page.keyboard.press("Control+z"));

    const middle = await at(PICTURE.x + PICTURE.width / 2, PICTURE.y + PICTURE.height / 2);
    for (const [name, [cx, cy], w, h] of [
      ["ink", [x + 40, y + 20], 70, 14],
      ["highlighter", [x + 40, y + 70], 70, 14],
      ["picture", middle, 80, 55],
    ]) {
      await tool("lasso");
      const loop = [[-w, -h], [w, -h], [w, h], [-w, h], [-w, -h + 2]].map(([dx, dy]) => [cx + dx, cy + dy]);
      await page.mouse.move(...loop[0]);
      await page.mouse.down();
      await run(`lasso around ${name}`, { frames: 7 }, { frames: 1 }, async () => {
        await move(loop.slice(1));
        await page.mouse.up();
      });
      await page.mouse.move(cx, cy);
      await page.mouse.down();
      await page.mouse.move(cx + 6, cy + 4);
      const drag = Array.from({ length: 8 }, (_, i) => [cx + 10 + i * 4, cy + 6 + i * 2]);
      await run(`drag ${name}`, { frames: 8 }, { frames: 1 }, () => move(drag));
      // a picture has a placeholder to move
      const geometry = name === "picture" ? 4096 : 0;
      await run(`drop ${name}`, { frames: 2, redraws: 2, geometry }, { redraws: 1 }, () => page.mouse.up());
      await page.keyboard.press("Control+z");
    }

    await tool("pen");
    for (let i = 0; i < 6; i++) {
      await page.mouse.move(x, y + 90 + i * 4);
      await page.mouse.down();
      await page.mouse.move(x + 30, y + 90 + i * 4);
      await page.mouse.up();
    }
    // the keys of one task: one frame, however many
    const burst = (key) =>
      page.evaluate((key) => {
        const init = { key, ctrlKey: true, bubbles: true, cancelable: true };
        for (let i = 0; i < 6; i++) document.body.dispatchEvent(new KeyboardEvent("keydown", init));
      }, key);
    await run("undo burst", { frames: 2, redraws: 2 }, { redraws: 1 }, () => burst("z"));
    await run("redo burst", { frames: 2, redraws: 2 }, { redraws: 1 }, () => burst("y"));

    // a frame each while the view moves, and nothing of the page is prepared or sent
    const moving = { frames: 400, redraws: 400 };
    const [mx, my] = [box.x + box.width / 2, box.y + box.height / 2];
    const zoom = async (deltaY) => {
      await page.keyboard.down("Control");
      await page.mouse.wheel(0, deltaY);
      await page.keyboard.up("Control");
    };
    const finger = (type, points) =>
      cdp.send("Input.dispatchTouchEvent", { type, touchPoints: points.map((p) => ({ x: mx, y: p, id: 0 })) });
    await tool("hand");
    await page.mouse.move(mx, my);
    for (const [name, action] of [
      ["wheel", () => page.mouse.wheel(0, 240)],
      ["pan", async () => {
        await page.mouse.down();
        await move([[mx - 10, my - 20], [mx - 20, my - 40], [mx - 30, my - 60]]);
        await page.mouse.up();
      }],
      ["fling", async () => {
        await finger("touchStart", [my + 90]);
        for (let i = 1; i < 10; i++) {
          await finger("touchMove", [my + 90 - i * 14]);
          await page.waitForTimeout(8);
        }
        await finger("touchEnd", []);
      }],
      ["zoom in", () => zoom(-240)],
      ["zoom out", () => zoom(240)],
      ["jump", () => page.mouse.wheel(0, 8000)],
    ]) {
      await run(name, moving, { redraws: 1 }, action);
      // half a second after the finger the controls get its size, and the canvas another height
      if (name === "fling") await page.waitForFunction(() => document.documentElement.dataset.touch === "true");
    }

    await page.locator('#tree .page[data-page="0"]').click();
    await run("switch", { frames: 40, redraws: 40, prepares: 2, geometry: coarse }, { prepares: 1, redraws: 1 }, () =>
      row(title).click(),
    );
  }
}

// a page that takes long to lay out is laid out in tasks (M19-9): what the user does in between is not lost, comes
// first, and never lands on the page that is still on screen
async function preparedInSteps(page, check, picture) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  const indexes = [];
  for (const name of ["Budget small", "Budget steps"]) indexes.push(Number(await row(name).getAttribute("data-page")));
  await row("Budget small").click();
  await quiet(page);
  // in one go: the page's own tasks do not run in between
  const c = await page.evaluate(([small, large]) => {
    const v = window.oxnote.viewer();
    const n = v.prepares();
    const of = (f) => (f(), [v.preparing(), v.prepares() - n]);
    const out = {
      opened: of(() => v.show_page(large)),
      step: of(() => v.prepare_some(0)),
      other: of(() => v.show_page(small)),
      again: of(() => v.show_page(large)),
    };
    return out;
  }, indexes);
  check(
    `${c.opened} ${c.step} ${c.other} ${c.again}` === "true,0 true,0 false,1 true,1",
    `a large page is laid out in steps, and another one asked for takes its place: ${JSON.stringify(c)}`,
  );

  await row("Budget small").click();
  await row("Budget steps").click();
  await quiet(page);
  const box = await page.locator("#canvas").boundingBox();
  // below the inserted picture, which stays selected
  const clip = { x: box.x, y: box.y + 130, width: 600, height: 370 };
  const shot = async () => (await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
  const before = await shot();
  await page.evaluate(() => window.oxnote.setTool("pen"));
  const preparing = await page.evaluate((bytes) => {
    const v = window.oxnote.viewer();
    const draw = ([x, y], [toX, toY]) => {
      v.pointer_down(0, 1, x, y, -1, NaN, NaN, performance.now());
      window.oxnote.moveTo(toX, toY, -1, performance.now() + 20);
      v.pointer_up(performance.now() + 40);
    };
    draw([60, 270], [400, 290]);
    draw([60, 300], [400, 320]);
    v.insert_file("p.png", new Uint8Array(bytes));
    const out = [v.preparing()];
    // the page being laid out still has it
    window.oxnote.setTool("eraser");
    draw([100, 260], [100, 285]);
    out.push(v.preparing());
    return out;
  }, [...picture]);
  await page.evaluate(() => window.oxnote.setTool("hand"));
  await quiet(page);
  const written = await shot();
  await row("Budget small").click();
  await quiet(page);
  await row("Budget steps").click();
  await quiet(page);
  const fresh = await shot();
  check(`${preparing}` === "true,true" && written !== before, `a page is edited while it is laid out: ${preparing}`);
  check(written === fresh, "what was erased meanwhile is gone as on the page opened anew");
}

// `open` picks a notebook while another one is open: its first page is begun once (it was twice), and it looks and is
// marked like one that was chosen (M19-9)
async function openedOnce(page, check, open) {
  await page.evaluate(() => window.oxnote.setTool("pen"));
  await page.evaluate(() => {
    // on this one viewer, until it is looked at
    const v = window.oxnote.viewer();
    const show = v.show_page;
    window.__shows = 0;
    v.show_page = function (...a) {
      window.__shows++;
      return show.apply(this, a);
    };
  });
  await open();
  await quiet(page);
  const c = await page.evaluate(() => {
    const v = window.oxnote.viewer();
    delete v.show_page;
    const rows = [...document.querySelectorAll("#tree .page")];
    return {
      again: window.__shows,
      prepares: v.prepares(),
      drawn: v.page_renders() > 0,
      marked: rows.map((r, i) => (r.classList.contains("selected") ? i : -1)).filter((i) => i >= 0),
      cursor: document.getElementById("stage").style.cursor,
      status: /\d pages?, .* opened in /.test(document.getElementById("status").textContent),
    };
  });
  check(
    c.again === 0 && c.drawn && `${c.marked}` === "0" && c.cursor === "crosshair" && c.status,
    `web budget (open): the first page is begun once, drawn and marked: ${JSON.stringify(c)}`,
  );
}

// another device deletes every page while the open one is laid out again (M19-9): it does not come back
async function deletedWhilePrepared(page, check, ids, shown) {
  await page.locator("#tree .page", { hasText: /^Budget steps$/ }).click();
  await quiet(page);
  const box = await page.locator("#canvas").boundingBox();
  const clip = { x: box.x, y: box.y, width: 700, height: 600 };
  const shot = async () => (await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
  const drawn = await shot();
  const c = await page.evaluate(([ids, shown]) => {
    const v = window.oxnote.viewer();
    const own = v.own_log();
    const path = `${own.slice(0, own.indexOf("log/"))}log/00000000-0000-4000-8000-0000000000de/00000000.jsonl`;
    const op = (op, i) => `${JSON.stringify({ seq: i + 1, clock: 5_000_000 + i, time: 0, op })}\n`;
    const follow = (ops) => {
      v.news_file(path, new TextEncoder().encode(ops.map(op).join("")));
      return JSON.parse(v.follow(undefined)).rows.filter((r) => r.page !== null).length;
    };
    const color = { r: 255, g: 240, b: 200, a: 255 };
    const paper = { type: "set_page_background", page: shown, background: { color } };
    const out = { pages: [follow([paper])], preparing: [v.preparing()] };
    out.pages.push(follow([paper, ...ids.map((id) => ({ type: "delete_page", id }))]));
    out.preparing.push(v.preparing());
    while (v.preparing()) v.prepare_some(1000);
    return out;
  }, [ids, shown]);
  // drawn once more
  await page.setViewportSize({ width: 1201, height: 800 });
  await quiet(page);
  const after = await shot();
  const blank = await page.evaluate(async (png) => {
    const img = new Image();
    img.src = `data:image/png;base64,${png}`;
    await img.decode();
    const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
    c.drawImage(img, 0, 0);
    const d = c.getImageData(0, 0, img.width, img.height).data;
    // the background is one colour
    return d.every((x, i) => x === d[i % 4]);
  }, after);
  check(
    c.pages[1] === 0 && `${c.preparing}` === "true,false" && drawn !== after && blank,
    `a page deleted elsewhere while it is laid out again is not shown any more: ${JSON.stringify({ ...c, blank })}`,
  );
}

// what the user does while a page is being opened (M19-9): nothing of it lays the page out at once or draws a frame,
// and when the page is there it looks as if it was done then
async function inputDuringSwitch(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  const box = await page.locator("#canvas").boundingBox();
  const shot = async () => {
    await quiet(page);
    return (await page.screenshot({ clip: { x: box.x, y: box.y, width: 700, height: 600 }, style: PAGE_ONLY })).toString("base64");
  };
  const open = async (name) => {
    await row("Budget large").click();
    await quiet(page);
    await row(name).click();
    return shot();
  };
  await page.evaluate(() => {
    const stage = document.getElementById("stage");
    // the pointers below are made up, the browser cannot capture them
    stage.setPointerCapture = () => {};
    const v = window.oxnote.viewer();
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    let t = 0;
    const pointer = (type, x, y, buttons = 1) => {
      const at = { clientX: r.left + x, clientY: r.top + y, buttons, button: type === "pointermove" ? -1 : 0 };
      const e = new PointerEvent(type, { ...at, pointerId: 77, pointerType: "mouse", bubbles: true, cancelable: true });
      Object.defineProperty(e, "timeStamp", { value: (t += 8) });
      // a made-up event lists no samples
      e.getCoalescedEvents = () => [e];
      canvas.dispatchEvent(e);
    };
    const stroke = (y, up = true) => {
      pointer("pointerdown", 60, y);
      for (let i = 1; i < 20; i++) pointer("pointermove", 60 + i * 12, y + (i % 3) * 5);
      if (up) pointer("pointerup", 300, y, 0);
    };
    const key = (key, ctrlKey = false) =>
      (document.activeElement ?? document.body).dispatchEvent(
        new KeyboardEvent("keydown", { key, ctrlKey, bubbles: true, cancelable: true }),
      );
    const type = (s) => {
      const el = document.activeElement;
      if (el?.id !== "text-input") return;
      el.value = s;
      el.dispatchEvent(new InputEvent("input", { data: s, bubbles: true }));
    };
    const wheel = (deltaY) =>
      canvas.dispatchEvent(new WheelEvent("wheel", { deltaY, bubbles: true, cancelable: true }));
    // each keeps the order: the undo takes back the stroke before it, what follows the wheel lands lower on the page
    window.__acts = {
      hover: () => pointer("pointermove", 200, 200, 0),
      "pen tool": () => window.oxnote.setTool("pen"),
      "pen hover": () => pointer("pointermove", 210, 200, 0),
      stroke: () => stroke(60),
      undo: () => key("z", true),
      "second stroke": () => stroke(100),
      wheel: () => wheel(50),
      "third stroke": () => stroke(130),
      "text tool": () => window.oxnote.setTool("text"),
      click: () => {
        pointer("pointerdown", 400, 60);
        pointer("pointerup", 400, 60, 0);
      },
      typing: () => type("kept"),
      enter: () => key("Enter"),
      "more typing": () => type("in order"),
      escape: () => key("Escape"),
      marker: () => window.oxnote.setTool("marker"),
      "open stroke": () => stroke(180, false),
    };
    // the rest of the open stroke, and nothing under the pointer
    window.__finish = () => {
      pointer("pointermove", 330, 220);
      pointer("pointerup", 330, 220, 0);
      window.oxnote.setTool("hand");
    };
    window.__run = () => {
      const out = [];
      for (const [name, act] of Object.entries(window.__acts)) {
        const before = [v.prepares(), window.__frames];
        const start = performance.now();
        act();
        const ms = performance.now() - start;
        const [prepares, frames] = [v.prepares() - before[0], window.__frames - before[1]];
        out.push({ name, ms, opening: v.opening(), prepares, frames });
      }
      return out;
    };
  });
  const undoTo = async (wanted) => {
    // the wheel is not undone
    await page.evaluate(() => window.oxnote.viewer().pan(0, 50));
    let now = await shot();
    for (let i = 0; i < 12 && now !== wanted; i++) {
      await page.keyboard.press("Control+z");
      now = await shot();
    }
    return now === wanted;
  };
  const saved = () =>
    page.evaluate(() => {
      const v = window.oxnote.viewer();
      return v.changed_files().reduce((n, f) => n + v.file_bytes(f).length, 0);
    });
  const small = await open("Budget small");
  const clean = await open("Budget steps");

  await row("Budget small").click();
  await quiet(page);
  const index = Number(await row("Budget steps").getAttribute("data-page"));
  const [acts, asked, painted] = await page.evaluate(async (index) => {
    document.querySelector(`#tree .page[data-page="${index}"]`).click();
    const v = window.oxnote.viewer();
    // the frame that the switch asked for
    while (window.oxnote.framePending()) await new Promise(requestAnimationFrame);
    // a write to the button makes the browser paint, even of the same text
    const writes = new MutationObserver(() => {});
    writes.observe(document.getElementById("save"), { childList: true, characterData: true, subtree: true });
    const acts = window.__run();
    const painted = writes.takeRecords().length;
    const asked = window.oxnote.framePending();
    while (v.opening()) await new Promise((go) => setTimeout(go));
    window.__finish();
    return [acts, asked, painted];
  }, index);
  const bad = acts.filter((a) => !a.opening || a.prepares + a.frames > 0);
  const slowest = acts.reduce((a, b) => (b.ms > a.ms ? b : a));
  check(
    bad.length === 0 && !asked && painted === 0,
    `web budget (Budget steps, input during a switch): prepares 0, frames 0, longest ${slowest.ms.toFixed(1)} ms ` +
      `(${slowest.name})${bad.map((a) => `; ${JSON.stringify(a)}`).join("")}${asked ? "; a frame asked for" : ""}` +
      (painted ? `; Save written ${painted} times` : ""),
  );
  const kept = await shot();
  check(kept !== clean && (await undoTo(clean)), "what was done during a switch can be undone on the new page");
  check((await open("Budget small")) === small, "nothing of it is on the page before");
  check((await open("Budget steps")) === clean, "the page is as before");
  await page.evaluate(() => (window.__run(), window.__finish()));
  const live = await shot();
  check(kept === live, "input during a switch gives the same page as after it");
  await undoTo(clean);

  await row("Budget small").click();
  await quiet(page);
  const bytes = await saved();
  await row("Budget steps").click();
  const opening = await page.evaluate((index) => {
    document.querySelector(`#tree .page[data-page="${index}"]`).click();
    window.__run();
    const opening = window.oxnote.viewer().opening();
    document.querySelector(`#tree .page[data-page="0"]`).click();
    window.__finish();
    return opening;
  }, index);
  await quiet(page);
  const more = (await saved()) - bytes;
  const numbers = JSON.stringify({ opening, more });
  check(opening && more > 0, `another page opened meanwhile: what was done is kept: ${numbers}`);
  check((await open("Budget small")) === small, "and is on no other page");
  check((await open("Budget steps")) !== clean, "but where it was done");
  const undone = async () => {
    await page.evaluate(() => window.oxnote.setTool("hand"));
    let now = await shot();
    for (let i = 0; i < 12 && now !== clean; i++) {
      await page.keyboard.press("Control+z");
      now = await shot();
    }
    return now === clean;
  };
  check(await undone(), "until it is undone");

  // a page is created, then deleted, while another one is still being opened and was drawn on
  const steps = await row("Budget steps").evaluate((el) => el.item.id);
  const strokesOn = (id) => page.evaluate((id) => JSON.parse(window.oxnote.viewer().tree_facts(id)).strokes, id);
  const start = await strokesOn(steps);
  let made = null;
  for (const [i, what] of ["created", "deleted"].entries()) {
    await row("Budget small").click();
    await quiet(page);
    const c = await page.evaluate(async ([index, made]) => {
      const v = window.oxnote.viewer();
      const edit = v.tree_edit;
      const told = new Promise((go) => {
        v.tree_edit = (command) => {
          delete v.tree_edit;
          const done = edit.call(v, command);
          go(JSON.parse(done).id);
          return done;
        };
      });
      const press = (el, init) =>
        el.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
      document.querySelector(`#tree .page[data-page="${index}"]`).click();
      window.oxnote.setTool("pen");
      window.__acts.stroke();
      const opening = v.opening();
      if (made) {
        const el = [...document.querySelectorAll("#tree .page")].find((el) => el.item.id === made);
        el.focus();
        press(el, { key: "Delete" });
        while (!document.getElementById("ask").open) await null;
        document.querySelector("#ask .danger").click();
      } else press(document.body, { key: "n", code: "KeyN", ctrlKey: true, altKey: true });
      return { opening, id: await told };
    }, [index, made]);
    if (!made) {
      await page.keyboard.press("Escape");
      made = c.id;
    }
    await quiet(page);
    const now = await strokesOn(steps);
    check(
      c.opening && now === start + i + 1 && (what === "deleted" || (await strokesOn(made)) === 0),
      `a page ${what} while the page drawn on is being opened: the ink is on that one: ${start} -> ${now} strokes, ` +
        `${JSON.stringify(c)}`,
    );
  }
  check((await open("Budget steps")) !== clean, "and is shown there");
  check(await undone(), "until it is undone");
}

// opening a page draws nothing before it is there, and ink that the view does not need is sent without drawing again
// what is on screen (M19-9): on a machine without a fast GPU each such frame held up what comes next
async function framesOfSwitch(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  await row("Budget small").click();
  await quiet(page);
  const index = Number(await row("Budget sent").getAttribute("data-page"));
  const c = await page.evaluate(async (index) => {
    const v = window.oxnote.viewer();
    const send = v.send_ink.bind(v);
    let sends = 0;
    v.send_ink = () => (sends++, send());
    const frame = v.frame;
    let early = 0;
    v.frame = (...a) => ((early += v.opening()), frame(...a));
    const [frames, renders, bytes] = [window.__frames, v.page_renders(), v.geometry_bytes()];
    document.querySelector(`#tree .page[data-page="${index}"]`).click();
    const opening = v.opening();
    while (v.opening()) await new Promise((go) => setTimeout(go));
    while (!window.oxnote.quiet()) await new Promise(requestAnimationFrame);
    delete v.send_ink;
    v.frame = frame;
    const mb = (v.geometry_bytes() - bytes) / 1e6;
    const rest = { frames: window.__frames - frames, renders: v.page_renders() - renders };
    return { opening, early, ...rest, sends, waiting: v.ink_waiting(), mb: mb.toFixed(1) };
  }, index);
  check(
    c.opening && c.early === 0 && c.frames <= 3 && c.renders <= 2 && c.sends >= 2 && !c.waiting,
    `web budget (Budget sent, switch): frames 3, none before the page is there: ${JSON.stringify(c)}`,
  );
  // what was sent that way is drawn like what a frame sent for itself
  const box = await page.locator("#canvas").boundingBox();
  const clip = { x: box.x, y: box.y, width: 700, height: 600 };
  const shots = [];
  for (const atOnce of [false, true]) {
    await row("Budget small").click();
    await quiet(page);
    await row("Budget sent").click();
    if (!atOnce) await quiet(page);
    await page.mouse.move(box.x + 400, box.y + 300);
    await page.mouse.wheel(0, 5000);
    await quiet(page);
    shots.push((await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64"));
  }
  check(shots[0] === shots[1], "ink sent without a frame is there when the view gets to it");
}

// the tip of a pointer resting on the canvas would stand still while a page is on its way: the cursor shows until the
// page does, also if something else asks for a frame meanwhile (M19-9)
async function tipDuringSwitch(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  await row("Budget small").click();
  await quiet(page);
  await page.evaluate(() => window.oxnote.setTool("marker"));
  const box = await page.locator("#canvas").boundingBox();
  await page.mouse.move(box.x + 300, box.y + 300);
  await quiet(page);
  const index = Number(await row("Budget sent").getAttribute("data-page"));
  const [before, chosen, drawn, after] = await page.evaluate(async (index) => {
    const v = window.oxnote.viewer();
    const cursor = () => `${v.opening()} ${document.getElementById("stage").style.cursor}`;
    const before = cursor();
    document.querySelector(`#tree .page[data-page="${index}"]`).click();
    const chosen = cursor();
    v.frame(performance.now(), 0);
    window.oxnote.setTool("marker");
    const drawn = cursor();
    while (!window.oxnote.quiet()) await new Promise(requestAnimationFrame);
    return [before, chosen, drawn, cursor()];
  }, index);
  check(
    before === "false none" && /^true (?!none)/.test(chosen) && drawn === chosen && after === "false none",
    `the cursor shows while a page is opened, then the tip: ${[before, chosen, drawn, after].join(", ")}`,
  );

  // a resize draws at once, also with a frame already asked for
  const timers = await page.evaluate(async () => {
    const [set, clear] = [window.setTimeout, window.clearTimeout];
    const rests = new Set();
    window.setTimeout = (go, ms, ...a) => {
      const id = set(go, ms, ...a);
      if (ms === 5000) rests.add(id);
      return id;
    };
    window.clearTimeout = (id) => (rests.delete(id), clear(id));
    const [stage, canvas] = [document.getElementById("stage"), document.getElementById("canvas")];
    const r = canvas.getBoundingClientRect();
    for (let i = 1; i <= 10; i++) {
      await new Promise(requestAnimationFrame);
      const at = { clientX: r.left + 100 + i * 5, clientY: r.top + 200 };
      canvas.dispatchEvent(new PointerEvent("pointermove", { ...at, pointerType: "pen", bubbles: true }));
      stage.style.maxWidth = `${r.width - i * 9}px`;
    }
    stage.style.maxWidth = "";
    for (let i = 0; i < 3 || !window.oxnote.quiet(); i++) await new Promise(requestAnimationFrame);
    [window.setTimeout, window.clearTimeout] = [set, clear];
    return rests.size;
  });
  check(timers === 1, `one timer waits for the view to rest after 10 resizes (${timers})`);
  await page.evaluate(() => window.oxnote.setTool("hand"));
}

// the first touch of the eraser or the lasso on a page does not make all its strokes ready for it (M19-10), and it finds
// the same ones as later: right after a switch, during it, and when everything is ready
async function firstTouch(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  const index = Number(await row("Budget sent").getAttribute("data-page"));
  const box = await page.locator("#canvas").boundingBox();
  const clip = { x: box.x, y: box.y, width: 700, height: 600 };
  const shot = async () => {
    await quiet(page);
    return (await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
  };
  await page.evaluate(() => {
    document.getElementById("stage").setPointerCapture = () => {};
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    const mouse = { pointerId: 78, pointerType: "mouse", bubbles: true, cancelable: true };
    window.__path = (points) =>
      points.forEach(([x, y], i) => {
        const type = i === 0 ? "pointerdown" : "pointermove";
        const at = { clientX: r.left + x, clientY: r.top + y, buttons: 1, button: i === 0 ? 0 : -1 };
        const e = new PointerEvent(type, { ...at, ...mouse });
        e.getCoalescedEvents = () => [e];
        canvas.dispatchEvent(e);
      });
    window.__lift = () => canvas.dispatchEvent(new PointerEvent("pointerup", mouse));
  });
  for (const [tool, path] of [
    ["eraser", Array.from({ length: 30 }, (_, i) => [60 + i * 20, 545 + i * 2])],
    ["lasso", [[30, 530], [460, 530], [460, 720], [30, 720]]],
  ]) {
    const shots = [];
    for (const when of ["during", "after", "ready"]) {
      await page.evaluate(() => window.oxnote.setTool("hand"));
      await row("Budget small").click();
      await quiet(page);
      const c = await page.evaluate(async ([index, tool, when, path]) => {
        const v = window.oxnote.viewer();
        const timed = (f) => {
          const start = performance.now();
          f();
          return performance.now() - start;
        };
        const touch = () => (window.__path(path), window.__lift());
        window.oxnote.setTool(tool);
        while (!window.oxnote.quiet()) await new Promise(requestAnimationFrame);
        const some = v.hits_some.bind(v);
        const steps = [];
        let beside = 0;
        v.hits_some = (ms) => {
          beside += v.ink_waiting();
          steps.push(timed(() => some(ms)));
        };
        document.querySelector(`#tree .page[data-page="${index}"]`).click();
        const opening = v.opening();
        if (when === "during") touch();
        // the page's own tasks do not run in between
        while (v.opening()) v.prepare_some(8);
        // the task that shows a page asks for its frame
        window.oxnote.setTool(tool);
        if (when === "ready") while (v.hits_waiting()) some(8);
        const ms = when === "during" ? 0 : timed(touch);
        const left = v.hits_waiting();
        some(0);
        const stops = v.hits_waiting();
        let sent = 0;
        while (!window.oxnote.quiet()) {
          sent += v.ink_waiting();
          await new Promise(requestAnimationFrame);
        }
        delete v.hits_some;
        const longest = Math.max(0, ...steps).toFixed(1);
        return { opening, ms: ms.toFixed(1), left, stops, steps: steps.length, longest, sent, beside };
      }, [index, tool, when, path]);
      const waits = when !== "ready";
      check(
        c.opening && c.left === waits && c.stops === waits && c.steps > 0 === waits,
        `web budget (Budget sent, first touch of the ${tool}, ${when}): the strokes are made ready in steps: ` +
          JSON.stringify(c),
      );
      check(c.sent > 0 && c.beside === 0, `the strokes wait until the ink is sent (${tool}, ${when}): ${c.beside} steps`);
      if (tool === "lasso") await page.keyboard.press("Delete");
      // the hand shows no tip
      await page.evaluate(() => window.oxnote.setTool("hand"));
      shots.push(await shot());
      await page.keyboard.press("Control+z");
      shots.push(await shot());
    }
    const [touched, untouched] = shots;
    check(
      touched !== untouched && shots.every((s, i) => s === shots[i % 2]),
      `the first touch of the ${tool} finds the same strokes whenever it comes, and undo is one step`,
    );
  }
  await page.evaluate(() => window.oxnote.setTool("hand"));
}

// the open sync panel follows edits, but nothing on the way of input reads the status (M12-2)
async function syncPanelWhileDrawing(page, check) {
  await page.locator("#tree .page", { hasText: /^Budget small$/ }).click();
  await quiet(page);
  await page.evaluate(() => {
    const v = window.oxnote.viewer();
    const read = v.sync_status.bind(v);
    window.__reads = 0;
    v.sync_status = (...args) => (window.__reads++, read(...args));
    window.oxnote.setTool("pen");
  });
  if (await page.locator("#sync").isHidden()) {
    await page.locator("#sync-button").click();
    await page.waitForSelector("#menu");
    await page.locator("#menu button").last().click();
  }
  await quiet(page);
  const box = await page.locator("#canvas").boundingBox();
  const reads = async (action) => {
    const before = await page.evaluate(() => window.__reads);
    await action();
    await quiet(page);
    return (await page.evaluate(() => window.__reads)) - before;
  };
  const ops = () => page.evaluate(() => document.getElementById("sync-lines").textContent.match(/this device: (\d+)/)?.[1]);
  const move = async (y, n) => {
    for (let i = 1; i <= n; i++) {
      await page.mouse.move(box.x + 60 + i * 8, y + (i % 2) * 4);
      await quiet(page);
    }
  };
  const y = box.y + 220;
  await page.mouse.move(box.x + 60, y);
  const before = await ops();
  const of = {
    hover: await reads(() => move(y, 6)),
    tool: await reads(() => page.evaluate(() => window.oxnote.setTool("pen"))),
    stroke: await reads(async () => {
      await page.mouse.move(box.x + 60, y);
      await page.mouse.down();
      await move(y, 12);
    }),
    lift: await reads(() => page.mouse.up()),
  };
  const after = await ops();
  check(
    of.hover + of.tool + of.stroke === 0 && of.lift === 1 && Number(after) > Number(before ?? 0),
    `web budget (sync panel open): the status is read once after a stroke: ${JSON.stringify({ ...of, before, after })}`,
  );
  await page.evaluate(() => delete window.oxnote.viewer().sync_status);
  await page.locator("#sync-button").click();
}

// the strokes are made ready for the eraser without getting in the way (M19-10): nothing while a pointer is down, one
// short step after a frame while frames are drawn, and all the rest once none came for a while
async function strokesBesideInput(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  const index = Number(await row("Budget sent").getAttribute("data-page"));
  await page.evaluate(() => window.oxnote.setTool("hand"));
  await row("Budget small").click();
  await quiet(page);
  const c = await page.evaluate(async (index) => {
    const v = window.oxnote.viewer();
    document.getElementById("stage").setPointerCapture = () => {};
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    const pointer = (type, pointerType, x, y, ctrlKey = false) => {
      const button = type === "pointermove" ? -1 : 0;
      const at = { clientX: r.left + x, clientY: r.top + y, buttons: type === "pointerup" ? 0 : 1, button, ctrlKey };
      const e = new PointerEvent(type, { ...at, pointerId: 79, pointerType, bubbles: true, cancelable: true });
      e.getCoalescedEvents = () => [e];
      canvas.dispatchEvent(e);
    };
    const frame = () => new Promise(requestAnimationFrame);
    window.oxnote.setTool("eraser");
    while (!window.oxnote.quiet()) await frame();
    const [some, draw] = [v.hits_some.bind(v), v.frame.bind(v)];
    let log = [];
    let slow = true;
    v.hits_some = (ms) => {
      log.push({ ms, at: performance.now() });
      // none at first, so that some are left to the end of the test on any machine
      if (!slow) some(ms);
    };
    v.frame = (...a) => (log.push({ frame: true, at: performance.now() }), draw(...a));
    const during = async (act) => {
      log = [];
      await act();
      const [out, left] = [{ frames: 0, steps: 0, wrong: 0 }, v.hits_waiting()];
      let last = null;
      for (const e of log) {
        if (e.frame) {
          out.frames++;
          last = { at: e.at, stepped: false };
          continue;
        }
        out.steps++;
        const calm = !last || e.at - last.at >= 99;
        const beside = last && !last.stepped && e.ms <= 2;
        if (!beside && !calm) out.wrong++;
        if (last) last.stepped = true;
      }
      return { ...out, left };
    };
    document.querySelector(`#tree .page[data-page="${index}"]`).click();
    while (v.opening() || v.ink_waiting()) await frame();
    const out = {};
    const drag = (type, ctrl) => async () => {
      pointer("pointerdown", type, 100, 100, ctrl);
      log = [];
      for (let i = 0; i < 20; i++) {
        pointer("pointermove", type, 100 + i * 5, 100 + i * 3, ctrl);
        await frame();
      }
      // held still for longer than the frames are waited for
      await new Promise((go) => setTimeout(go, 250));
      await frame();
      const held = log;
      pointer("pointerup", type, 200, 160, ctrl);
      log = held.slice();
    };
    out.stroke = await during(drag("pen", false));
    out.pan = await during(drag("mouse", true));
    out.wheel = await during(async () => {
      for (let i = 0; i < 20; i++) {
        canvas.dispatchEvent(new WheelEvent("wheel", { deltaY: 7.5, bubbles: true, cancelable: true }));
        await frame();
      }
    });
    slow = false;
    out.rest = await during(async () => {
      while (!window.oxnote.quiet()) await frame();
    });
    delete v.hits_some;
    delete v.frame;
    return out;
  }, index);
  const calls = JSON.stringify(c);
  for (const held of [c.stroke, c.pan]) {
    check(held.frames > 0 && held.steps === 0 && held.left, `no strokes are made ready while a pointer is down: ${calls}`);
  }
  const { wheel, rest } = c;
  check(
    wheel.frames > 0 && wheel.steps > 0 && wheel.wrong === 0 && wheel.left,
    `while frames are drawn the strokes get one short step after each: ${calls}`,
  );
  check(rest.steps > 0 && rest.wrong === 0 && !rest.left, `the strokes are all ready in the end: ${calls}`);
  await page.evaluate(() => window.oxnote.setTool("hand"));
  await page.keyboard.press("Control+z");
  await quiet(page);
}

// strokes brought back all over a page are on top until a page with them at their places is there (M10-21): that one is
// laid out and shown only in a pause, once, and dropped when another page is opened
async function placesInPauses(page, check) {
  const row = (name) => page.locator("#tree .page", { hasText: new RegExp(`^${name}$`) });
  const [index, other] = [
    Number(await row("Budget steps").getAttribute("data-page")),
    Number(await row("Budget small").getAttribute("data-page")),
  ];
  const round = async ([index, other]) => {
    const APART = 12;
    const v = window.oxnote.viewer();
    document.getElementById("stage").setPointerCapture = () => {};
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    const pointer = (type, pointerType, x, y, ctrlKey = false) => {
      const button = type === "pointermove" ? -1 : 0;
      const at = { clientX: r.left + x, clientY: r.top + y, buttons: type === "pointerup" ? 0 : 1, button, ctrlKey };
      const e = new PointerEvent(type, { ...at, pointerId: 80, pointerType, bubbles: true, cancelable: true });
      e.getCoalescedEvents = () => [e];
      canvas.dispatchEvent(e);
    };
    const key = (key) => canvas.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true }));
    // one of the canvas: with a worker's beats the page's own frames do not wait for it
    const frame = async () => {
      do await new Promise(requestAnimationFrame);
      while (window.oxnote.framePending());
    };
    const settled = async () => {
      while (!window.oxnote.quiet()) await frame();
    };
    const open = async (index) => {
      document.querySelector(`#tree .page[data-page="${index}"]`).click();
      await settled();
    };
    const y = (i) => 60 + i * 8;
    window.oxnote.setTool("pen");
    for (let i = 0; i < 2 * APART; i++) {
      pointer("pointerdown", "pen", 60, y(i));
      pointer("pointermove", "pen", 90, y(i));
      pointer("pointerup", "pen", 90, y(i));
    }
    window.oxnote.setTool("eraser");
    for (let i = 0; i < APART; i++) {
      pointer("pointerdown", "pen", 75, y(2 * i));
      pointer("pointerup", "pen", 75, y(2 * i));
    }
    window.oxnote.setTool("hand");
    await settled();
    // laid out without them
    await open(other);
    await open(index);

    const [some, draw] = [v.places_some.bind(v), v.frame.bind(v)];
    let log = [];
    let slow = true;
    v.places_some = (ms) => {
      log.push({ step: true, at: performance.now() });
      // begun but not done, so that some of it is left on any machine
      return some(slow ? 0 : ms);
    };
    v.frame = (...a) => (log.push({ at: performance.now() }), draw(...a));
    const during = async (act) => {
      log = [];
      const before = v.prepares();
      await act();
      const [prepares, left] = [v.prepares() - before, v.places_waiting()];
      const out = { frames: 0, steps: 0, wrong: 0, apart: 0, prepares, left };
      let last = -Infinity;
      for (const e of log) {
        if (!e.step) {
          out.frames++;
          out.apart = Math.max(out.apart, out.frames > 1 ? e.at - last : 0);
          last = e.at;
          continue;
        }
        out.steps++;
        if (e.at - last < 99) out.wrong++;
      }
      return out;
    };
    const held = async (keys) => {
      for (const k of keys) {
        for (let i = 0; i < APART; i++) {
          key(k);
          await frame();
        }
      }
    };
    const out = {};
    out.undo = await during(() => held("zyz"));
    out.pan = await during(async () => {
      pointer("pointerdown", "mouse", 200, 200, true);
      // held still for longer than a pause
      await new Promise((go) => setTimeout(go, 250));
      pointer("pointermove", "mouse", 200, 190, true);
      await frame();
      pointer("pointerup", "mouse", 200, 190, true);
    });
    // begun in a pause, then the view moves on
    out.begun = await during(async () => {
      while (v.places_waiting() && !log.some((e) => e.step)) await frame();
      slow = false;
      for (let i = 0; i < 20; i++) {
        canvas.dispatchEvent(new WheelEvent("wheel", { deltaY: i % 2 ? 7.5 : -7.5, bubbles: true, cancelable: true }));
        await frame();
      }
    });
    out.rest = await during(async () => {
      await settled();
      await new Promise((go) => setTimeout(go, 250));
    });
    await held("y");
    await open(other);
    await open(index);
    await held("z");
    out.waits = v.places_waiting();
    out.other = await during(async () => {
      await open(other);
      await new Promise((go) => setTimeout(go, 250));
    });
    delete v.places_some;
    delete v.frame;
    return out;
  };
  // a busy machine stops for longer than a pause between two frames: again, and if it does so each time, the page may
  // have been shown there, once
  const stopped = (part) => part.apart >= 99;
  let c;
  for (let tries = 0; tries < 3; tries++) {
    await row("Budget steps").click();
    await quiet(page);
    c = await page.evaluate(round, [index, other]);
    if (!stopped(c.undo) && !stopped(c.begun)) break;
  }
  const calls = JSON.stringify(c);
  const { undo, pan, begun, rest } = c;
  check(
    undo.frames > 30 && undo.left && undo.prepares === 0 && undo.wrong === 0,
    `no page for strokes at their places while undo is held: ${calls}`,
  );
  check(pan.left && pan.prepares + pan.steps === 0, `nor while a pointer is down: ${calls}`);
  check(
    begun.frames > 10 && begun.wrong === 0 && ((begun.left && begun.prepares === 0) || stopped(begun)),
    `a page begun in a pause is not shown while the view moves: ${calls}`,
  );
  const shown = begun.prepares + rest.prepares;
  check(shown === 1 && rest.wrong === 0 && !rest.left, `it is shown once, in the next pause: ${calls}`);
  check(c.waits && !c.other.left && c.other.prepares === 1, `another page takes its place: ${calls}`);
}

// A command with no waiting input must leave the large page to its own layout tasks.
async function commandsDuringSwitch(page, check) {
  const c = await page.evaluate(() => {
    const v = window.oxnote.viewer();
    const rows = [...document.querySelectorAll("#tree .page")];
    const row = (title) => rows.find((el) => el.textContent === title);
    const large = row("Budget steps");
    const small = row("Budget small");
    const other = row("Budget large").item.id;
    const finish = () => {
      while (v.preparing()) v.prepare_some(1000);
    };
    const open = () => {
      v.show_page(Number(small.dataset.page));
      finish();
      v.show_page(Number(large.dataset.page));
      if (!v.opening()) throw Error("the page did not need layout");
    };
    open();
    const ignored = !v.scroll_to(0, 900);
    finish();
    const before = JSON.parse(v.view_state()).y;
    const scroll = ignored && before < 100 && v.scroll_to(0, 900) && JSON.parse(v.view_state()).y > 500;
    const canvas = document.getElementById("canvas");
    const view = () => [v.view_version(), v.view_state(), v.view_extent()];
    v.resize(1200, 800, 1);
    const once = view();
    v.resize(2400, 1600, 2);
    const twice = view();
    v.resize(2000, 1600, 2);
    const scale = String(once) === String(twice) && v.view_version() !== twice[0];
    v.resize(canvas.width, canvas.height, devicePixelRatio);
    const facts = () => v.tree_facts(other);
    const rename = (name) => v.tree_edit(JSON.stringify({ do: "rename", id: other, name }));
    const times = { facts: [], rename: [], target: [] };
    let deferred = true;
    for (let i = 0; i < 7; i++) {
      const name = i === 6 ? "Budget large" : `Test ${i}`;
      const actions = { facts, rename: () => rename(name), target: () => v.text_target() };
      for (const [name, run] of Object.entries(actions)) {
        open();
        const start = performance.now();
        run();
        times[name].push(performance.now() - start);
        deferred &&= v.opening();
        finish();
      }
    }
    const medians = Object.values(times).map((a) => Number(a.sort((x, y) => x - y)[3].toFixed(2)));
    const count = () => JSON.parse(v.tree_facts(large.item.id)).strokes;
    const strokes = count();
    open();
    v.set_tool("pen");
    v.pointer_down(0, 1, 500, 40, -1, NaN, NaN, performance.now());
    window.oxnote.moveTo(600, 70, -1, performance.now());
    v.pointer_up(performance.now());
    v.pause("no folder");
    const refused = (run) => {
      try {
        run();
        return false;
      } catch {
        return true;
      }
    };
    const blocked = refused(facts) && refused(() => rename("blocked"));
    const waiting = v.unsaved() && v.opening();
    v.follow(undefined);
    finish();
    const kept = count() === strokes + 1;
    return { scroll, scale, deferred, medians, blocked, waiting, kept };
  });
  check(c.scroll, "the scroll bar works only once the page is there");
  check(c.scale, "twice the pixels at twice the scale leaves the view and its version alone");
  check(c.deferred && Math.max(...c.medians) < 20, `layout waits for facts, rename and text target (ms): ${c.medians}`);
  check(c.blocked && c.waiting && c.kept, `paused tree commands keep the queued stroke: ${JSON.stringify(c)}`);
}

module.exports = {
  budgetPages,
  commandsDuringSwitch,
  deletedWhilePrepared,
  firstTouch,
  framesOfSwitch,
  hostBudgets,
  inputDuringSwitch,
  openedOnce,
  placesInPauses,
  preparedInSteps,
  strokesBesideInput,
  syncPanelWhileDrawing,
  tipDuringSwitch,
};
