import { ICON_LINE, MOTION, PATHS } from "./pkg/values.js";

export let SYNC_ICONS, TOUCH_ICONS;
let LOST_STEPS;

export function installGlyphs(manifest) {
  ({ sync: SYNC_ICONS, touch: TOUCH_ICONS } = JSON.parse(manifest));
  LOST_STEPS = {
    [SYNC_ICONS.lost_edits[0]]: [MOTION.lostStem],
    [SYNC_ICONS.lost_edits[1]]: [
      MOTION.lostArms, MOTION.lostArms, MOTION.lostHeads, MOTION.lostHeads, MOTION.lostHeads, MOTION.lostHeads,
    ],
  };
}

const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const GONE = { opacity: 0, transform: `scale(${MOTION.goneScale})`, filter: `blur(${MOTION.goneBlurPx}px)` };
const HERE = { opacity: 1, transform: "scale(1)", filter: "blur(0)" };

function drawn(d) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("fill", "none");
  s.setAttribute("stroke", "currentColor");
  s.setAttribute("stroke-width", String(ICON_LINE));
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
  box.style.transition = quick ? "" : `transform var(--press) var(--ease-out), color ${time}ms ease`;
  box.style.color = tone ? `var(--${tone})` : "";
  const wanted = [frame, sign].filter(Boolean);
  const live = [...box.children];
  const snap = (s) => {
    const cs = getComputedStyle(s);
    return {
      opacity: cs.opacity,
      transform: cs.transform === "none" ? "scale(1)" : cs.transform,
      filter: cs.filter === "none" ? "blur(0)" : cs.filter,
    };
  };
  for (const s of live) {
    if (wanted.includes(s.dataset.d)) {
      if (quick) {
        for (const anim of s.getAnimations({ subtree: true })) anim.cancel();
        for (const path of s.children) {
          path.style.opacity = path.style.strokeDasharray = path.style.strokeDashoffset = "";
        }
      }
      continue;
    }
    if (!s.dataset.d) {
      if (quick) {
        for (const anim of s.getAnimations({ subtree: true })) anim.cancel();
        s.remove();
      }
      continue;
    }
    const now = quick ? null : snap(s);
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
    s.dataset.was = s.dataset.d;
    s.dataset.d = "";
    s.animate(frames, { duration, easing: "ease-in-out", fill: "forwards" }).onfinish = () => {
      if (!s.dataset.d) s.remove();
    };
  }
  for (const d of wanted) {
    if (live.some((s) => s.dataset.d === d)) continue;
    const reviving = !quick && !isStateChange && live.find((s) => !s.dataset.d && s.dataset.was === d);
    if (reviving) {
      const now = snap(reviving);
      reviving.dataset.d = d;
      delete reviving.dataset.was;
      for (const anim of reviving.getAnimations({ subtree: true })) {
        anim.onfinish = null;
        anim.cancel();
      }
      reviving.animate([now, HERE], { duration: time, easing: MOTION.easeOut });
      continue;
    }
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
  if (quick) moving.delete(box);
  else watch(box);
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
    `stroke-linejoin='round'><path d='${PATHS[name]}'/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
};

export function icon(name, color = "currentColor", width = ICON_LINE) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const path = document.createElementNS(svg.namespaceURI, "path");
  svg.setAttribute("viewBox", name === "sample" ? "0 0 60 20" : "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  path.setAttribute("d", PATHS[name] ?? "M6 14Q20 1 30 10T54 6");
  path.setAttribute("stroke", color);
  path.setAttribute("stroke-width", width);
  path.setAttribute("stroke-linejoin", "round");
  path.setAttribute("stroke-linecap", "round");
  path.setAttribute("fill", "none");
  svg.append(path);
  return svg;
}
