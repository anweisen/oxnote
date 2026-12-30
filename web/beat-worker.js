// Has all animation frames where the page has only half of them, and shows the pictures the page draws.
// Each message {id, type, ...} is answered with {id, value} or {id, error}; without one it does nothing.
/** @type {ImageBitmapRenderingContext} */
let shown = null;

const frame = () => new Promise((done) => requestAnimationFrame(done));

/** @type {Record<BeatMessage["type"], (data: BeatMessage) => Promise<number[] | void> | void>} */
const answers = {
  // the times between animation frames
  async frames({ count }) {
    const at = [];
    while (at.length <= count) {
      await frame();
      at.push(performance.now());
    }
    return at.slice(1).map((ms, i) => ms - at[i]);
  },
  canvas({ canvas }) {
    shown = canvas.getContext("bitmaprenderer");
    if (!shown) throw new Error("no bitmaprenderer");
  },
  picture: ({ bitmap }) => shown.transferFromImageBitmap(bitmap),
  // the next animation frame
  beat: () => frame().then(() => {}),
};

self.onmessage = async ({ data }) => {
  try {
    self.postMessage({ id: data.id, value: await answers[data.type](data) });
  } catch (e) {
    self.postMessage({ id: data.id, error: String(e) });
  }
};
