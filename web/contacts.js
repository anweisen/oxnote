// What becomes of a pointer that went down on the canvas, until it is known to have lifted. Browsers lose lifts, so a
// contact that seems to be over is only taken for over: its stroke ends, others may use the canvas, and if it goes on
// after all, so does the stroke, as a new one. Pure state: `page` ends and begins strokes (see `contacts`).
//
// A contact is in one of these states. A pointer without a record is NONE: whatever it does draws nothing, because its
// contact did not begin on the canvas, is over for certain or lost the canvas to another one.
//   DRAWS   its stroke is in progress
//   CUT     it is down, but the app ended its stroke (to save it, or for an edit elsewhere)
//   RESTS   it is down and draws nothing: it pans, zooms, or its page is gone
//   SILENT  taken for lifted, by a guess. Does not count as down
//
// event                       DRAWS     CUT       RESTS     SILENT    why
// down of the same pointer,   ends,     NONE      NONE      NONE      nothing goes down twice, so the contact before is
//   on the canvas or not      NONE                                    over. On the canvas the router says what comes:
//                                                                     DRAWS, RESTS, or NONE if it is ignored
// down of another one that    ends,     SILENT    NONE      same      there is one pen, a first finger comes after all
//   speaks against it (1)     SILENT                                  others, and one that draws is not still. A guess
// pen down on the canvas,     ends,     NONE      NONE      NONE      the pen beats the hand and the mouse. What a
//   for touch and mouse       NONE                                    finger drew was a palm: the router took it back
// a pen's button is down in   ends,     SILENT,   SILENT,   SILENT,   no contact yet, but one that begins now begins on
//   the air over the canvas   SILENT,   apart     apart     apart     the canvas and is told as a move, not as a down.
//                             apart                                   From NONE as well. It is a new stroke, with the
//                                                                     tool that is chosen then
// any other down              same      same      same      same      beside a contact others are ignored (router)
// second finger of a pinch    RESTS     RESTS     same      same      the two move the page, the stroke is taken back
// move with contact           draws     DRAWS     pans      DRAWS     no contact is lost: the stroke goes on from its
//                                                                     last point, with its own tool, or apart if
//                                                                     the view has moved since. From SILENT it
//                                                                     takes the canvas back from who got it by the
//                                                                     guess: those that went down later are ignored, as
//                                                                     if there had been none
// move without contact        ends,     SILENT,   NONE      SILENT,   it lifted, or a sample was wrong. If it goes on,
//                             SILENT,   apart               apart     then where it touches: `apart` draws no line over
//                             apart                                   where it did not touch
// another pen hovers          ends,     SILENT    NONE      same      there is one pen. A guess
//   (pens only)               SILENT
// a pen hovers (touch only)   NONE      NONE      same      NONE      the hand of who writes: the router took it back
// it grows into a palm        RESTS     RESTS     same      same      the router took it back, or refuses it when it
//                                                                     goes on
// leaves the canvas           same      same      same      apart:    what it does outside is not seen, so a contact
//                                                           NONE      that comes back may have begun there
// up                          ends,     NONE      NONE      NONE      over for certain
//                             NONE
// cancel                      dropped,  NONE      NONE      NONE      the browser took it for something else
//                             NONE
// capture lost without up     ends,     SILENT    NONE      same      mostly a lift that got lost. A guess
//                             SILENT
// page hidden, frozen, back   ends,     SILENT    NONE      same      no lift is seen meanwhile. A guess
//                             SILENT
// tool, colour, width chosen  same      same      same      same      a stroke keeps what it began with
// other page or notebook      RESTS     RESTS     same      NONE      nothing goes on on another page. The viewer has
//                                                                     ended the stroke with its page, and the router
//                                                                     ends pans and pinches
// the app ends the stroke     ends,     same      same      same      the contact is known to be down
//                             CUT
// a long touch opens a menu   ends,     NONE      NONE      NONE      the menu has it
//                             NONE
//
// (1) of the same type if it is a pen or the first finger; or a mouse, when the contact was still for STILL_MS
// A pan that was taken for over stays so: only scrolling is lost, and going on would need no less than a stroke does.
// A selection that was being dragged stays where it is if another tool was chosen meanwhile. Ink that goes on closes a
// text box, as every press of a pen does. Of two pens at once the later one rests until it is lifted.
// If the page takes no edits when a stroke would go on, the contact is as good as refused: CUT becomes RESTS, SILENT
// becomes NONE.

export const DRAWS = "draws";
export const CUT = "cut";
export const RESTS = "rests";
export const SILENT = "silent";

const STILL_MS = 500;

// `page`:
//   stop(contact, up)     ends its stroke as a lift does, or as the event `up` says. Without one it returns how the
//                         stroke was drawn, which `go` finds in `contact.how`
//   free(contact)         others may use the canvas: it counts as lifted for the router
//   go(contact, at, e)    its stroke goes on from `at`; returns the state it has then, null if it is refused. Of a
//                         SILENT one the router does not know yet. Without `contact.how` it is a new stroke
//   moved(contact)        whether the view is another one than when its stroke ended
//   changed()             `drawing` or `size` is another one
/** @param {ContactsPage} page */
export function contacts(page) {
  // id -> {id, type, state, last, moved, how}; `last`: its last sample, null once it is apart
  const all = new Map();
  let drawing = null;
  let size = 0;

  function put(c, state) {
    const [had, was] = [c.state, size];
    if (had === state) return;
    size += /** @type {any} */ (state && state !== SILENT) - /** @type {any} */ (had && had !== SILENT);
    c.state = state;
    if (state) all.set(c.id, c);
    else if (all.get(c.id) === c) all.delete(c.id);
    if (state === DRAWS) drawing = c;
    else if (drawing === c) drawing = null;
    if (size !== was || had === DRAWS || state === DRAWS) page.changed();
  }

  // `state`: what it is after its stroke has ended and the router has let it go
  function end(c, state) {
    if (c.state === DRAWS) c.how = page.stop(c);
    if (c.state !== SILENT) page.free(c);
    put(c, state);
  }
  const guess = (c) => c.state !== SILENT && end(c, c.state === RESTS ? null : SILENT);

  // the router gave the canvas to the pen
  function penOnly(pen) {
    for (const c of all.values()) {
      if (c === pen || c.type === "pen") continue;
      if (c.state === DRAWS && c.type === "mouse") page.stop(c);
      put(c, null);
    }
  }

  return {
    // how many are down
    get size() {
      return size;
    },
    get drawing() {
      return drawing;
    },
    // whether one keeps others out: all do but fingers that move the page
    get busy() {
      for (const c of all.values()) {
        if (c.state === DRAWS || c.state === CUT || (c.state === RESTS && c.type !== "touch")) return true;
      }
      return false;
    },
    state: (id) => all.get(id)?.state ?? null,

    // any pointer goes down anywhere; before anything else hears of it
    press(e) {
      for (const c of all.values()) {
        if (c.id === e.pointerId) end(c, null);
        else if (c.type === e.pointerType && (c.type === "pen" || e.isPrimary)) guess(c);
        else if (e.pointerType === "mouse" && e.timeStamp - c.moved > STILL_MS) guess(c);
      }
    },
    // the router took this press on the canvas; `state`: DRAWS or RESTS
    begin(e, state, at) {
      const { pointerId: id, pointerType: type, timeStamp: moved } = e;
      const c = { id, type, state: null, last: at, moved, how: null };
      const pinch = c.type === "touch" && state === RESTS;
      for (const o of all.values()) if (pinch && o.type === "touch" && o.state !== SILENT) put(o, RESTS);
      // before the others go: it is never as if all had lifted
      put(c, state);
      if (c.type === "pen") penOnly(c);
    },
    // a pen with a button held is over the canvas without contact, which `hover` was told
    near(e) {
      const { pointerId: id, pointerType: type, timeStamp: moved } = e;
      const c = all.get(id);
      if (c) c.how = null;
      else put({ id, type, state: null, last: null, moved, how: null }, SILENT);
    },
    // a move with contact on the canvas: 0 it draws nothing, 1 it draws, 2 it draws and has begun with `first()`
    touch(e, first) {
      const c = all.get(e.pointerId);
      if (!c) return 0;
      c.moved = e.timeStamp;
      if (c.state === DRAWS) return 1;
      if (c.state === RESTS) return 0;
      if (c.state === SILENT) {
        // `all` is in the order they went down
        let later = false;
        for (const o of all.values()) {
          if (o === c) later = true;
          else if (o.state === SILENT) later && put(o, null);
          // the router takes back what a hand did beside the pen, and knows what fingers do together
          else if (o.type !== "touch" || (o.state !== RESTS && c.type !== "pen")) end(o, RESTS);
        }
      }
      const apart = !c.last || page.moved(c);
      const at = apart ? first() : c.last;
      const state = page.go(c, at, e);
      put(c, state ?? (c.state === CUT ? RESTS : null));
      if (state && c.type === "pen") penOnly(c);
      if (state !== DRAWS) return 0;
      c.last = at;
      return apart ? 2 : 1;
    },
    // any pointer moves without contact anywhere
    hover(e) {
      for (const c of all.values()) {
        if (c.id === e.pointerId) {
          guess(c);
          c.last = null;
        } else if (e.pointerType !== "pen") continue;
        else if (c.type === "pen") guess(c);
        else if (c.type === "touch" && c.state === SILENT) put(c, null);
      }
    },
    // a pen hovers and the router took the finger's stroke back
    palm() {
      for (const c of all.values()) if (c.type === "touch" && c.state !== RESTS) put(c, null);
    },
    // the router took it back, it is still down
    grown(id) {
      const c = all.get(id);
      if (c && c.state !== SILENT) put(c, RESTS);
    },
    leave(id) {
      const c = all.get(id);
      if (c?.state === SILENT && !c.last) put(c, null);
    },
    // it lifted or was cancelled; the router knows
    up(e) {
      const c = all.get(e.pointerId);
      if (c?.state === DRAWS) page.stop(c, e);
      if (c) put(c, null);
    },
    lost(id) {
      const c = all.get(id);
      if (c) guess(c);
    },
    hide() {
      for (const c of all.values()) guess(c);
    },
    turn() {
      for (const c of all.values()) {
        if (c.state === RESTS) page.free(c);
        // a pen that is only near has nothing of the page before
        if (c.state !== SILENT) put(c, RESTS);
        else if (c.last || c.how) put(c, null);
      }
    },
    cut() {
      if (!drawing) return;
      drawing.how = page.stop(drawing);
      put(drawing, CUT);
    },
    drop(id) {
      const c = all.get(id);
      if (c) end(c, null);
    },
  };
}
