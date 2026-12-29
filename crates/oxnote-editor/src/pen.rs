//! What the buttons of a pen mean, the same on every platform: which of them erase, while the pen hovers, when it
//! touches and while it draws. Hosts pass on what the system reports and do what [`PenButtons`] says; they never look
//! at a button themselves. Cases: `contracts/pen-buttons.json`, which also run through the hosts.

use oxnote_ink::PointerKind;

/// The buttons as the pointer events of the system have them: a small number, so that a host can pass it with the event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PenFlags(pub u8);

impl PenFlags {
  /// The side button.
  pub const BARREL: u8 = 1;
  /// The pen is turned round, or a button acts as its eraser end.
  pub const ERASER: u8 = 2;

  pub fn new(barrel: bool, eraser: bool) -> Self {
    Self((u8::from(barrel) * Self::BARREL) | (u8::from(eraser) * Self::ERASER))
  }
}

/// Where the tip is in an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PenTip {
  /// It hovers, lifts or is cancelled.
  Air = 0,
  /// It touches now. Nothing goes down twice, so a contact before is over, also if its lift got lost.
  Lands = 1,
  /// It stays on the surface.
  On = 2,
}

/// What an event of the pen that may draw does to its stroke.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PenStep {
  /// Nothing touches.
  Air = 0,
  /// A stroke begins with the current kind: at the touch, or in the middle of a contact whose beginning was not seen.
  Begins = 1,
  GoesOn = 2,
  /// A button changed so soon after the touch that it belongs to it: what was drawn since is dropped, and a stroke with
  /// the current kind begins here.
  Restarts = 3,
  /// A button changed while drawing: the stroke ends here and stays, and one with the current kind begins.
  Switches = 4,
  /// The stroke ends.
  Lifts = 5,
}

/// A change of the buttons this soon after the touch (ms) belongs to it: pens report them late.
const GRACE_MS: u32 = 50;

/// HID digitizer usages of the side button and the eraser end: barrel switch, tip switch while turned round (invert,
/// eraser) and second barrel switch.
const ERASING_USAGES: [u16; 4] = [0x3c, 0x44, 0x45, 0x5a];

/// Whether the switches a pen reports as on (HID usages of the digitizer page) mean erasing.
pub fn usages_erase(usages: &[u16]) -> bool {
  usages.iter().any(|u| ERASING_USAGES.contains(u))
}

/// The state of the pen's buttons. A host that only guesses a lift (a capture that got lost, a hidden page) says nothing:
/// if the contact goes on, so does its stroke, with the buttons as they are then.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PenButtons {
  /// Whether the pen erases by its own report; `None` where the system has none, or before the first one.
  report: Option<bool>,
  /// The stroke in progress: what it does, and when it began (ms).
  stroke: Option<(PointerKind, u32)>,
  /// The last answer of [`PenButtons::shows`].
  shown: bool,
}

impl PenButtons {
  /// The pen's own report came, or (`None`) the pen is away and the next one may be another.
  pub fn reports(&mut self, erases: Option<bool>) {
    self.report = erases;
  }

  /// What the pen does now. Its own report wins over the eraser flag, which Windows keeps as it was when the pen came
  /// into range.
  pub fn kind(&self, flags: PenFlags) -> PointerKind {
    let eraser = self.report.unwrap_or(flags.0 & PenFlags::ERASER != 0);
    match eraser || flags.0 & PenFlags::BARREL != 0 {
      true => PointerKind::Eraser,
      false => PointerKind::Pen,
    }
  }

  /// An event of the pen whose contact goes to the page, not of one that the router ignores.
  pub fn step(&mut self, kind: PointerKind, tip: PenTip, t_ms: u32) -> PenStep {
    let was = self.stroke;
    match (tip, was) {
      (PenTip::Air, _) => {
        self.stroke = None;
        if was.is_some() { PenStep::Lifts } else { PenStep::Air }
      }
      (PenTip::On, Some((drawn, since))) => {
        if drawn == kind {
          return PenStep::GoesOn;
        }
        self.stroke = Some((kind, t_ms));
        // the clock may wrap
        match t_ms.wrapping_sub(since) < GRACE_MS {
          true => PenStep::Restarts,
          false => PenStep::Switches,
        }
      }
      (PenTip::Lands, _) | (PenTip::On, None) => {
        self.stroke = Some((kind, t_ms));
        PenStep::Begins
      }
    }
  }

  /// The contact is over for certain, without an event of its own.
  pub fn ends(&mut self) {
    self.stroke = None;
  }

  /// Whether to show the eraser as the tool, if that changed. `draws`: the pen goes to the page, not to a mouse.
  pub fn shows(&mut self, kind: PointerKind, draws: bool) -> Option<bool> {
    let erases = kind == PointerKind::Eraser && draws;
    (std::mem::replace(&mut self.shown, erases) != erases).then_some(erases)
  }
}
