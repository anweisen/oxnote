const paths = {
  rail: "M3 4h18v16H3zM9 4v16",
  folder: "M2 19V5h7l3 3h8v3M2 19l3-8h17l-3 8z",
  file: "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h4",
  insert: "M11 4H3v16h18v-8M3 17l6-6 5 5 2-2 5 5M18 2v8m-4-4h8",
  save: "M3 3h14l4 4v14H3zM8 3v6h8V3M7 21v-8h10v8",
  undo: "M9 5l-6 6 6 6M3 11h11q7 0 7 8",
  redo: "M15 5l6 6-6 6m6-6H10q-7 0-7 8",
  fit: "M3 4v16M21 4v16M6 12h12m-9-3-3 3 3 3m6-6 3 3-3 3",
  sync: "M21 5v6h-6M3 19v-6h6M4 8a9 9 0 0 1 17 3M3 13a9 9 0 0 0 17 3",
  gear: "M10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5L7 6l2-1z" +
    "M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0",
  hand: "M7 13V6a1.6 1.6 0 0 1 3.2 0v5-7a1.6 1.6 0 0 1 3.2 0v7-6a1.6 1.6 0 0 1 3.2 0v7-4a1.6 1.6 0 0 1 3.2 0v7" +
    "a7 7 0 0 1-12 5l-5-7q-1-3 2-2z",
  pen: "M3 21l3-11 8-3 3-5 5 5-5 3-3 8zM3 21l7-7m0-1a1 1 0 1 0 2 0 1 1 0 1 0-2 0M14 7l3 3",
  pencil: "M3 21l1-5L18 2l4 4L8 20zM4 16l4 4M15 5l4 4",
  marker: "M8 17l-2-2 1-4L16 2l6 6-9 9-4 1zM7 11l6 6M7 16l-4 4h5l2-2M3 22h15",
  eraser: "M3 14L15 2l7 7-12 12H9zM8 9l7 7M9 21h12",
  lasso: "M8 16C-3 13 3 3 12 3s15 12 0 14c-7 1-5-6-2-4s-1 9-6 8",
  text: "M4 8V4h16v4M12 4v16m-4 0h8",
  touch: "M7 10a6 6 0 1 1 11-2M10 14V8a2 2 0 0 1 4 0v4l5 1q2 1 1 4l-2 5h-8l-5-7q0-3 3-1l2 2",
  arrow: "M9 6l6 6-6 6",
  close: "M5 5l14 14M19 5 5 19",
  plus: "M12 5v14M5 12h14",
  subpage: "M5 4v11h9M18 9v12M12 15h12",
  search: "M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0M15.5 15.5L21 21",
  rename: "M4 20h16M5 16l1-4 9-9 3 3-9 9z",
  indent: "M4 5h16M11 12h9M4 19h16M4 9l3 3-3 3",
  outdent: "M4 5h16M11 12h9M4 19h16M7 9l-3 3 3 3",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14M10 11v6M14 11v6",
  book: "M5 19V5q0-2 2-2h12v18H7q-2 0-2-2t2-2h12",
  group: "M2 19V5h7l3 3h10v11z",
  section: "M4 3h11v2h5v7h-5v9H4z",
  cut: "M8 8l12 10M8 16L20 6M8.5 6.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0M8.5 17.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0",
  copy: "M9 9h12v12H9zM5 15H3V3h12v2",
  paste: "M9 5H5v16h14V5h-4M9 3h6v4H9z",
  all: "M4 4h4M4 4v4M20 4h-4M20 4v4M4 20h4M4 20v-4M20 20h-4M20 20v-4M9 9h6v6H9z",
  tick: "M5 12l5 5L19 7",
  expand: "M7 9l5 5 5-5M7 4l5 5 5-5M4 20h16",
  collapse: "M7 14l5-5 5 5M7 19l5-5 5 5M4 4h16",
  theme: "M12 3a9 9 0 1 0 0 18zM12 3a9 9 0 0 1 0 18M12 8h6M12 12h8M12 16h6",
  moon: "M20 14A8.5 8.5 0 1 1 10 4a7 7 0 0 0 10 10z",
  sun: "M16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2",
  keyboard: "M2 6h20v12H2zM6 10h.1M10 10h.1M14 10h.1M18 10h.1M7 14h10",
  info: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v6M12 7.5v.1",
  warning: "M12 4L2.5 20h19zM12 10v5M12 17.5v.1",
};

// Shared 24-unit sync and touch paths and motion values; checked against `oxnote_editor::{icons, motion}` by Rust tests.
const CIRCLE_FRAME = "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0";
const FOLDER_FRAME = "M11 19H2V5h7l3 3h9v2";

// [frame, sign, tone, roundSign, frameless]
export const SYNC_ICONS = {
  in_sync: [CIRCLE_FRAME, "M7.5 12.5l3 3 6-6.5", "dim", false, false],
  waiting: [CIRCLE_FRAME, "M12 7v5l3.5 2.5", "warn", true, false],
  on_device: [FOLDER_FRAME, "M15 20.3a4 4 0 1 0-.7-3.8M14 13v3.5h3.5", "warn", true, false],
  browser_only: ["M3 4h18v16H3z", "M3 9h18M9 14.5h6", "accent", false, false],
  lost_edits: [
    "M12 21v-7",
    "M12 14L4 4.5M12 14l8-9.5M4 4.5V10M4 4.5h5.5M20 4.5V10M20 4.5h-5.5",
    "bad",
    false,
    true,
  ],
  read_error: ["M12 4L2.5 20h19z", "M12 10v5M12 17.5v.1", "bad", false, false],
  paused: ["M8.5 3h7L21 8.5v7L15.5 21h-7L3 15.5v-7z", "M10 9v6M14 9v6", "bad", false, false],
  read_only: ["M4 10.5h16V21H4z", "M7.5 10.5V7.5a4.5 4.5 0 0 1 9 0v3M12 14.5v2.5", "dim", false, false],
};

const FINGER = "M10 16v-6a2 2 0 0 1 4 0v4l4 1q2 .6 1.4 3l-1 4h-7l-4.5-6q0-2.5 2.6-1z";
export const TOUCH_ICONS = {
  auto: [FINGER, "M6.2 12a6.5 6.5 0 1 1 11.6 0", "", false, false],
  draw: [FINGER, "M2.5 7C4 1.5 6.5 1.5 7 4s2.5 3 4 0 4-2 4.5 0 2.5 2 5.5-1.5", "", false, false],
  pan: [FINGER, "M3 5h18M6 2L3 5l3 3M18 2l3 3-3 3", "", false, false],
};

export const MOTION = {
  pressMs: 120,
  pressScale: 0.92,
  clickMs: 180,
  menuOpenMs: 150,
  menuStartScale: 0.97,
  tooltipShowMs: 125,
  confirmMs: 200,
  confirmScale: 0.86,
  stateChangeMs: 600,
  easeOut: "cubic-bezier(.23, 1, .32, 1)",
  stepCurve: "cubic-bezier(.3, 0, .3, 1)",
  goneScale: 0.72,
  goneBlurPx: 1.5,
  turnEndMs: 300,
  turnScale: 0.8,
  turnBlurPx: 0.5,
  turnDeg: 90,
  turnRoundDeg: 270,
  frameOutFrac: 0.55,
  frameInDelayFrac: 0.1,
  markBlendDelayFrac: 0.2,
  signDrawStartMs: 240,
  signDrawDurationMs: 360,
  lostStem: [180, 170],
  lostArms: [290, 190],
  lostHeads: [420, 180],
};

const LOST_STEPS = {
  [SYNC_ICONS.lost_edits[0]]: [MOTION.lostStem],
  [SYNC_ICONS.lost_edits[1]]: [
    MOTION.lostArms,
    MOTION.lostArms,
    MOTION.lostHeads,
    MOTION.lostHeads,
    MOTION.lostHeads,
    MOTION.lostHeads,
  ],
};

const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const GONE = { opacity: 0, transform: `scale(${MOTION.goneScale})`, filter: `blur(${MOTION.goneBlurPx}px)` };
const HERE = { opacity: 1, transform: "scale(1)", filter: "blur(0)" };

function drawn(d) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("fill", "none");
  s.setAttribute("stroke", "currentColor");
  s.setAttribute("stroke-width", "1.7");
  s.setAttribute("stroke-linecap", "round");
  s.setAttribute("stroke-linejoin", "round");
  s.setAttribute("aria-hidden", "true");
  for (const line of LOST_STEPS[d] ? d.match(/M[^M]+/g) : [d]) {
    const p = document.createElementNS(s.namespaceURI, "path");
    p.setAttribute("d", line);
    p.setAttribute("pathLength", "1");
    s.append(p);
  }
  s.dataset.d = d;
  return s;
}

const moving = new WeakSet();
function watch(box) {
  moving.add(box);
  const animations = box.getAnimations({ subtree: true });
  Promise.allSettled(animations.map(a => a.finished)).then(() => {
    if (!box.getAnimations({ subtree: true }).length) moving.delete(box);
  });
}

// Morphs a two-layer glyph (`[frame, sign, tone, roundSign, frameless]`) from what is currently on screen.
// `isStateChange`: 600 ms three-step morph; false: 180 ms blend leaving shared parts (finger) still.
export function morph(box, [frame, sign, tone, roundSign = false, frameless = false], time = 0, isStateChange = false) {
  const quiet = still() || document.hidden;
  const target = [frame, sign, tone, roundSign, frameless].join("|");
  if (box.children.length && box.dataset.target === target) {
    if (quiet) finishGlyph(box);
    return;
  }
  box.dataset.target = target;
  const quick = !time || quiet || !box.children.length;
  box.style.transition = quick ? "" : `color ${time}ms ease`;
  box.style.color = tone ? `var(--${tone})` : "";
  const wanted = [frame, sign].filter(Boolean);
  const live = [...box.children];
  for (const s of live) {
    if (wanted.includes(s.dataset.d)) continue;
    if (!s.dataset.d) {
      if (quick) {
        for (const anim of s.getAnimations({ subtree: true })) anim.cancel();
        s.remove();
      }
      continue;
    }
    const cs = quick ? null : getComputedStyle(s);
    const now = cs && {
      opacity: cs.opacity,
      transform: cs.transform === "none" ? "scale(1)" : cs.transform,
      filter: cs.filter === "none" ? "blur(0)" : cs.filter,
    };
    if (!quick) {
      for (const path of s.children) {
        const { opacity, strokeDasharray, strokeDashoffset } = getComputedStyle(path);
        Object.assign(path.style, { opacity, strokeDasharray, strokeDashoffset });
      }
    }
    for (const anim of s.getAnimations({ subtree: true })) anim.cancel();
    if (quick) {
      s.remove();
      continue;
    }
    const open = s.dataset.open === "1";
    const turns = isStateChange && (s.dataset.part === "sign" || open);
    const deg = s.dataset.round === "1" ? MOTION.turnRoundDeg : MOTION.turnDeg;
    const frames = turns
      ? [
        now,
        { opacity: Number(now.opacity) * (open ? 0.6 : 1), offset: 0.5 },
        { opacity: 0, transform: `rotate(${deg}deg) scale(${MOTION.turnScale})`, filter: `blur(${MOTION.turnBlurPx}px)` },
      ]
      : [now, GONE];
    const duration = turns ? Math.round(time * (MOTION.turnEndMs / MOTION.stateChangeMs)) : Math.round(time * MOTION.frameOutFrac);
    s.animate(frames, { duration, easing: "ease-in-out", fill: "forwards" }).onfinish = () => s.remove();
    s.dataset.d = "";
  }
  for (const d of wanted) {
    if (live.some((s) => s.dataset.d === d)) continue;
    const s = box.appendChild(drawn(d));
    s.dataset.part = d === sign ? "sign" : "frame";
    if (d === sign && roundSign) s.dataset.round = "1";
    if (frameless) s.dataset.open = "1";
    if (quick) continue;
    if (isStateChange && LOST_STEPS[d]) {
      const scale = time / MOTION.stateChangeMs;
      LOST_STEPS[d].forEach(([at, dur], i) => {
        s.children[i].animate(
          [
            { strokeDasharray: 1, strokeDashoffset: 1, opacity: 0 },
            { opacity: 1, offset: 0.1 },
            { strokeDasharray: 1, strokeDashoffset: 0, opacity: 1 },
          ],
          { duration: Math.round(dur * scale), delay: Math.round(at * scale), easing: MOTION.stepCurve, fill: "backwards" },
        );
      });
    } else if (isStateChange && d === sign) {
      const scale = time / MOTION.stateChangeMs;
      const opts = {
        duration: Math.round(MOTION.signDrawDurationMs * scale),
        delay: Math.round(MOTION.signDrawStartMs * scale),
        easing: MOTION.easeOut,
        fill: "backwards",
      };
      s.firstChild.animate([{ strokeDasharray: 1, strokeDashoffset: 1 }, { strokeDasharray: 1, strokeDashoffset: 0 }], opts);
      s.animate([{ opacity: 0 }, { opacity: 1, offset: 0.08 }, { opacity: 1 }], opts);
    } else {
      const delayFrac = d === sign && frame ? MOTION.markBlendDelayFrac : MOTION.frameInDelayFrac;
      s.animate([GONE, HERE], {
        duration: Math.round(time * (1 - delayFrac)),
        delay: Math.round(time * delayFrac),
        easing: MOTION.easeOut,
        fill: "backwards",
      });
    }
  }
  if (!quick) watch(box);
}

// Finishes any running glyph animations immediately (e.g. when a stroke starts).
export function finishGlyph(box) {
  if (!box || !moving.delete(box)) return;
  for (const s of [...box.children]) {
    const leaving = !s.dataset.d;
    for (const anim of s.getAnimations({ subtree: true })) anim.cancel();
    if (leaving) s.remove();
  }
  for (const anim of box.getAnimations()) anim.cancel();
}

// Ctrl+S confirmation: one short press of the sync icon to 0.86 in 200 ms.
export function confirmPress(box) {
  if (!box || still() || document.hidden) return;
  const start = getComputedStyle(box).transform;
  for (const anim of box.getAnimations()) if (anim.id === "confirm") anim.cancel();
  box.animate(
    [{ transform: start }, { transform: `scale(${MOTION.confirmScale})` }, { transform: "scale(1)" }],
    { id: "confirm", duration: MOTION.confirmMs, easing: "ease-in-out" },
  );
  watch(box);
}

// the same drawing as a mask for CSS, `solid`: with its inside
export const maskOf = (name, solid = false) => {
  const look = `fill='${solid ? "#000" : "none"}' stroke='#000' stroke-width='2'`;
  const svg = `<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' ${look} stroke-linecap='round' ` +
    `stroke-linejoin='round'><path d='${paths[name]}'/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
};

export function icon(name, color = "currentColor", width = 1.7) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const path = document.createElementNS(svg.namespaceURI, "path");
  svg.setAttribute("viewBox", name === "sample" ? "0 0 60 20" : "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  path.setAttribute("d", paths[name] ?? "M6 14Q20 1 30 10T54 6");
  path.setAttribute("stroke", color);
  path.setAttribute("stroke-width", width);
  path.setAttribute("stroke-linejoin", "round");
  path.setAttribute("stroke-linecap", "round");
  path.setAttribute("fill", "none");
  svg.append(path);
  return svg;
}
