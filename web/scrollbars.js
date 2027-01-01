// The scroll bars over the page. They show where the view is while it moves, by transforms alone, and take no input
// themselves: the page asks `press` first, so that pen and touch write where they are.

const STAY_MS = 900;
const SHORTEST = 36;
// from the edge, for a mouse
const NEAR = 18;
const HIT = 14;

// `app`: {version, extent, opening, rect, scrollTo}; `version`: another number whenever `extent` is another one
/** @param {BarsApp} app */
export function scrollBars(app) {
  /** @type {any} */
  const over = document.getElementById("over");
  const bars = {
    down: { el: over.querySelector(".down"), at: "y", size: "h", move: "translateY" },
    across: { el: over.querySelector(".across"), at: "x", size: "w", move: "translateX" },
  };
  const all = Object.values(bars);
  for (const bar of all) {
    bar.window = bar.el.firstElementChild;
    bar.end = bar.window.firstElementChild;
    bar.styles = [bar.window.style, bar.end.style];
    bar.places = [null, null];
  }
  // the version of the last frame, and the extent with its own, which is only asked for when it matters
  let version;
  let extent;
  let extentVersion;
  // the extent the bars were laid out for
  let known = null;
  let later = 0;
  new ResizeObserver(() => {
    const [down, across] = [bars.down.el, bars.across.el];
    Object.assign(bars.down, { track: down.clientHeight, before: down.offsetTop });
    Object.assign(bars.across, { track: across.clientWidth, before: across.offsetLeft,
      edge: across.offsetTop + across.offsetHeight + 3 });
    known = null;
    still = true;
    if (extent && (drag || all.some((bar) => bar.on))) {
      look();
      place();
    }
  }).observe(over);
  // the next view is one of another page or size, which is no movement
  let still = true;
  let adopt = false;
  // {bar, id, share}, `over` once another page is there or the bar stops scrolling
  let drag = null;

  function look() {
    const now = app.version();
    if (now === extentVersion) return;
    extentVersion = now;
    extent = JSON.parse(app.extent());
  }

  function moved() {
    later = 0;
    const before = extent?.view;
    look();
    const first = adopt;
    adopt = false;
    if (first || !before) {
      if (drag || all.some((bar) => bar.on)) place();
      return;
    }
    // more ink on the page does not move it
    const { view } = extent;
    show(all.filter(({ at, size }) => view[at] !== before[at] || view[size] !== before[size]));
  }

  // a bar that stays as it is costs nothing
  function put(bar, i, px) {
    if (bar.places[i] === px) return;
    bar.places[i] = px;
    bar.styles[i].transform = `${bar.move}(${px}px)`;
  }

  function place() {
    if (known === extent) return;
    known = extent;
    const { view, range } = extent;
    for (const bar of all) {
      const { at, size, track } = bar;
      const scrolls = track > SHORTEST && range[size] > view[size] + 0.5;
      if (scrolls !== bar.scrolls) bar.el.hidden = !scrolls;
      bar.scrolls = scrolls;
      if (!bar.scrolls) {
        if (bar.on) off(bar);
        if (drag?.bar === bar) letGo();
        continue;
      }
      bar.length = Math.max(SHORTEST, (view[size] / range[size]) * track);
      const way = track - bar.length;
      // page points for each pixel of it
      bar.scale = (range[size] - view[size]) / way;
      bar.start = range[at];
      // an animation or another size of the window can leave the range for a moment
      bar.from = Math.max(0, Math.min((view[at] - range[at]) / bar.scale, way));
      put(bar, 0, Math.round(bar.from * 100) / 100);
      put(bar, 1, Math.round((bar.length - track) * 100) / 100);
    }
  }

  function show(which) {
    place();
    for (const bar of which) {
      stay(bar);
      if (bar.on === bar.scrolls) continue;
      bar.on = bar.scrolls;
      bar.el.classList.remove("cut");
      bar.el.classList.toggle("on", bar.on);
    }
  }

  // for a while from now
  function stay(bar) {
    bar.movedAt = performance.now();
    bar.timer ||= setTimeout(fade, STAY_MS, bar);
  }

  function fade(bar) {
    const left = bar.movedAt + STAY_MS - performance.now();
    bar.timer = 0;
    if (bar.near || drag?.bar === bar) return;
    if (left > 5) bar.timer = setTimeout(fade, left, bar);
    else off(bar);
  }

  function off(bar) {
    bar.on = false;
    bar.el.classList.remove("on");
  }

  function letGo() {
    drag.bar.el.classList.remove("held");
    drag.over = true;
  }

  const hit = (e) => {
    const r = app.rect();
    const [right, x, y] = [r.right - e.clientX, e.clientX - r.left, e.clientY - r.top];
    // the page can go on below the bar
    const bottom = bars.across.edge - y;
    const on = (bar, side, along) =>
      side >= 0 && side < HIT && bar.on && bar.scrolls && along >= bar.from && along <= bar.from + bar.length;
    const inside = right >= 0 && bottom >= 0;
    return { down: inside && right < NEAR, across: inside && bottom < NEAR,
      bar: on(bars.down, right, y - bars.down.before) ? bars.down : on(bars.across, bottom, x - bars.across.before) ? bars.across : null };
  };

  const alongOf = (bar, e) => {
    const r = app.rect();
    return (bar.at === "y" ? e.clientY - r.top : e.clientX - r.left) - bar.before;
  };

  return {
    // after a frame: only a view that moved shows them, not another page or size. What they need is done in a task of
    // its own, once the frame is on its way
    follow() {
      const now = app.version();
      const first = still;
      // until the first frame of the page
      if (still) still = app.opening();
      if (now === version) return;
      version = now;
      adopt ||= first;
      later ||= setTimeout(moved);
    },
    // the next view is another page's
    skip() {
      still = true;
      if (drag) letGo();
      this.gone();
    },
    // at once: somebody writes
    gone() {
      // let a pending moved() adopt silently instead of leaving `adopt` set past a cancelled stroke
      if (later) adopt = true;
      for (const bar of all) {
        clearTimeout(bar.timer);
        bar.timer = 0;
        bar.near = false;
        bar.el.classList.add("cut");
        off(bar);
      }
    },
    // it moves without contact: its release was missed
    lifted(id) {
      if (id === drag?.id) this.cancel();
    },
    cancel() {
      if (!drag) return;
      const { bar } = drag;
      letGo();
      drag = null;
      stay(bar);
    },
    // a mouse that hovers; whether it is on a bar, where it would not draw
    hover(e) {
      const mouse = e.pointerType === "mouse";
      if (!mouse && !bars.down.near && !bars.across.near) return false;
      const at = mouse ? hit(e) : {};
      if (at.down || at.across) look();
      for (const name in bars) {
        const bar = bars[name];
        if (at[name]) show([bar]);
        else if (bar.near) stay(bar);
        bar.near = !!at[name];
      }
      return !!at.bar;
    },
    leave() {
      this.hover({});
    },
    press(e) {
      if (drag) this.cancel();
      if (e.pointerType !== "mouse" || e.button !== 0) return false;
      const { bar } = hit(e);
      if (!bar) return false;
      const share = Math.max(0, Math.min(1, (alongOf(bar, e) - bar.from) / bar.length));
      drag = { bar, id: e.pointerId, share };
      bar.el.classList.add("held");
      return true;
    },
    move(e) {
      if (e.pointerId !== drag?.id) return false;
      if (drag.over) return true;
      look();
      place();
      if (drag.over) return true;
      const { bar, share } = drag;
      const to = bar.start + (alongOf(bar, e) - share * bar.length) * bar.scale;
      const { view } = extent;
      app.scrollTo(bar.at === "x" ? to : view.x, bar.at === "y" ? to : view.y);
      return true;
    },
    release(e) {
      if (e.pointerId !== drag?.id) return false;
      const { bar } = drag;
      letGo();
      drag = null;
      stay(bar);
      return true;
    },
    dragging: () => !!drag,
  };
}
