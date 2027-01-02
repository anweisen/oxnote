//! What is beside the page, over it or closed in a window of a size. The shells ask in every frame and draw the answer.
//!
//! Lengths are logical pixels at the normal text size: with text of 200 % a window counts as half as large.

/// The page keeps at least this beside what is open. What does not fit beside it lies over it.
pub const PAGE_WIDTH: f32 = 320.;
/// In a lower page an open panel takes all below the title bar.
pub const PAGE_HEIGHT: f32 = 200.;
/// In a window wider than this the page list is beside the page, up to it a drawer over it.
pub const LIST_BESIDE: f32 = 672.;
/// The width of the list until the user changes it.
pub const LIST_WIDTH: f32 = 248.;
/// What the user can make of it, never more than half the window. These two do not grow with the text.
pub const LIST_MIN: f32 = 180.;
pub const LIST_MAX: f32 = 560.;
pub const DRAWER_WIDTH: f32 = 304.;
/// Of the window: beside the drawer there is always a place to press that closes it.
pub const DRAWER_SHARE: f32 = 0.88;
/// From this width on a panel is beside the page, below it over it.
pub const PANEL_BESIDE: f32 = 960.;
pub const PANEL_WIDTH: f32 = 304.;
/// In a window wider than this the commands of the title bar have their names, up to it they are icons.
pub const COMMANDS_NAMED: f32 = 1120.;
/// Up to this they are under "More".
pub const COMMANDS_SHOWN: f32 = 672.;
/// Undo and Redo stay in the bar down to this with a mouse. Below it the title and the buttons of the window need
/// their room.
pub const HISTORY_SHOWN: f32 = 360.;
/// The same for fingers where the buttons of the window are in the bar too: the desktop. Without them there is room for
/// both down to `HISTORY_SHOWN`.
pub const HISTORY_SHOWN_TOUCH: f32 = 448.;
/// From this width on the tools have their names. With the colours of a pen the row takes 1181 in German, 1268 with the
/// larger buttons for fingers in English.
pub const TOOLS_NAMED: f32 = 1280.;
/// Up to this height, a phone on its side, Settings take the whole window, as in a narrow one. The web alone asks so far:
/// the desktop shows them as a panel.
pub const SETTINGS_WHOLE: f32 = 480.;
pub const NOTICE_WIDTH: f32 = 480.;
/// Of the page.
pub const NOTICES_SHARE: f32 = 0.4;
/// Left indent of a row in the page list: 14 px per level up to the fourth, then 4 px.
pub const INDENT_STEP: f32 = 14.;
pub const INDENT_DEEP: f32 = 4.;
pub const INDENT_FULL: usize = 4;
/// Minimum width a row of the list keeps for its title, in logical pixels.
pub const TITLE_MIN: f32 = 96.;

/// Left indent of a row at `depth` (0 at the top of the list) inside `room` (width left in the row for indent and title
/// together), in logical pixels.
pub fn row_indent(depth: usize, room: f32) -> f32 {
  let raw = depth.min(INDENT_FULL) as f32 * INDENT_STEP + depth.saturating_sub(INDENT_FULL) as f32 * INDENT_DEEP;
  raw.min((room - TITLE_MIN).max(0.))
}

/// Whether a row can show more beside its title, such as the number of its pages, which leaves it `room`.
pub fn row_has_room(room: f32) -> bool {
  room >= TITLE_MIN
}

/// The page list as the user left it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct List {
  /// Beside the page, in a window that is wide enough. Kept while it is not.
  pub open: bool,
  /// Over the page, in a narrow window.
  pub drawer: bool,
  /// In the pixels of the window, `None` if never changed.
  pub width: Option<f32>,
}

impl Default for List {
  fn default() -> Self {
    Self {
      open: true,
      drawer: false,
      width: None,
    }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
  /// Of the window, in its pixels.
  pub width: f32,
  pub height: f32,
  /// The text size, 1 for the normal one.
  pub text: f32,
  /// Controls are sized for a finger (44 px).
  pub touch: bool,
  /// What the tools take of the width when they are at a side.
  pub beside: f32,
  /// What the bars above the page take of the height.
  pub above: f32,
  pub list: List,
  /// Whether Sync or the settings are open.
  pub panel: bool,
}

/// Where a part is, with its width in the pixels of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Place {
  #[default]
  Closed,
  Beside(f32),
  Over(f32),
  /// All below the title bar.
  Whole,
}

impl Place {
  pub fn shown(self) -> bool {
    self != Place::Closed
  }

  pub fn is_over(self) -> bool {
    matches!(self, Place::Over(_) | Place::Whole)
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Labels {
  #[default]
  Named,
  Icons,
  /// Under a button "More".
  More,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Notices {
  /// At most, both.
  pub width: f32,
  pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Plan {
  /// Over the page it closes with a press beside it or on a page.
  pub list: Place,
  pub panel: Place,
  /// See [`Plan::command`].
  pub commands: Labels,
  /// Undo and Redo are in the bar while the other commands are under "More".
  pub history: bool,
  pub tools: Labels,
  pub notices: Notices,
}

/// Whether the list is a drawer in this window.
fn narrow(i: &Input) -> bool {
  i.width <= LIST_BESIDE * i.text
}

fn list_beside(i: &Input) -> f32 {
  let width = i.list.width.unwrap_or(LIST_WIDTH * i.text).clamp(LIST_MIN, LIST_MAX);
  width.min(i.width / 2.).min(i.width - i.beside - PAGE_WIDTH * i.text)
}

/// Of the title bar. Where its commands are does not depend on what lies below.
pub fn commands(width: f32, text: f32) -> Labels {
  if width > COMMANDS_NAMED * text {
    Labels::Named
  } else if width > COMMANDS_SHOWN * text {
    Labels::Icons
  } else {
    Labels::More
  }
}

pub fn plan(i: Input) -> Plan {
  let from = |width: f32| i.width >= width * i.text;
  let page = i.height - i.above;
  let panel = if !i.panel {
    Place::Closed
  } else if narrow(&i) || page < PAGE_HEIGHT * i.text {
    Place::Whole
  } else if from(PANEL_BESIDE) {
    Place::Beside(PANEL_WIDTH * i.text)
  } else {
    Place::Over(PANEL_WIDTH * i.text)
  };
  let list = if narrow(&i) {
    if i.list.drawer && !i.panel {
      Place::Over((DRAWER_WIDTH * i.text).min(i.width * DRAWER_SHARE))
    } else {
      Place::Closed
    }
  } else {
    let width = list_beside(&i);
    let taken = match panel {
      Place::Beside(panel) => width + panel + i.beside,
      _ => width + i.beside,
    };
    // the half of a rounding is no reason to close
    if i.list.open && i.width - taken >= PAGE_WIDTH * i.text - 0.5 {
      Place::Beside(width)
    } else {
      Place::Closed
    }
  };
  Plan {
    list,
    panel,
    commands: commands(i.width, i.text),
    history: from(if i.touch { HISTORY_SHOWN_TOUCH } else { HISTORY_SHOWN }),
    tools: if from(TOOLS_NAMED) {
      Labels::Named
    } else {
      Labels::Icons
    },
    notices: Notices {
      width: NOTICE_WIDTH * i.text,
      height: page.max(0.) * NOTICES_SHARE,
    },
  }
}

/// The list as it stays: a drawer that had to go for a panel or for a wider window does not come back by itself.
pub fn kept(i: Input) -> List {
  List {
    drawer: i.list.drawer && narrow(&i) && !i.panel,
    ..i.list
  }
}

/// What a press on the button of the list does: the list after it, and whether an open panel stays.
pub fn toggled(i: Input) -> (List, bool) {
  let open = !plan(i).list.shown();
  let mut list = i.list;
  if narrow(&i) {
    list.drawer = open;
    return (list, i.panel && !open);
  }
  list.open = open;
  let now = plan(Input { list, ..i });
  // the list is asked for, so what lies over it or takes its room goes
  (list, i.panel && (!open || now.list.shown() && !now.panel.is_over()))
}

/// The width of the list when its edge is dragged to `to`. It stops where a panel beside the page would close it.
pub fn dragged(i: Input, to: f32) -> f32 {
  let width = Some(to);
  let list = List { width, ..i.list };
  let taken = match plan(i).panel {
    Place::Beside(panel) => panel,
    _ => 0.,
  };
  let most = i.width - i.beside - taken - PAGE_WIDTH * i.text;
  list_beside(&Input { list, ..i }).min(most).round()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn window(width: f32, height: f32) -> Input {
    Input {
      width,
      height,
      text: 1.,
      touch: false,
      beside: 0.,
      above: 76.,
      list: List::default(),
      panel: false,
    }
  }

  fn all() -> impl Iterator<Item = Input> {
    let lists = [None, Some(1.), Some(180.), Some(400.), Some(9999.)].map(|width| {
      [(false, false), (true, false), (false, true), (true, true)].map(|(open, drawer)| List { open, drawer, width })
    });
    let lists = lists.into_iter().flatten();
    lists.flat_map(|list| {
      [320., 420., 568., 800., 1440.].into_iter().flat_map(move |height| {
        [1., 1.5, 2.].into_iter().flat_map(move |text| {
          [0., 96.].into_iter().flat_map(move |beside| {
            [false, true].into_iter().flat_map(move |panel| {
              (240..=3840).step_by(4).map(move |width| Input {
                text,
                beside,
                list,
                panel,
                ..window(width as f32, height)
              })
            })
          })
        })
      })
    })
  }

  #[test]
  fn the_page_keeps_its_size_or_what_lies_over_it_can_be_closed() {
    for i in all() {
      let p = plan(i);
      let beside = [p.list, p.panel].map(|p| if let Place::Beside(w) = p { w } else { 0. });
      let taken: f32 = beside.iter().sum();
      if taken > 0. {
        assert!(i.width - i.beside - taken >= PAGE_WIDTH * i.text - 1., "{i:?}: {p:?}");
      }
      assert!(beside.iter().all(|w| *w >= 0.), "{i:?}: {p:?}");
      // a place to press beside the drawer
      if let Place::Over(w) = p.list {
        assert!(w <= i.width * DRAWER_SHARE && !p.panel.shown(), "{i:?}: {p:?}");
      }
      assert_ne!(p.list, Place::Whole);
      assert_eq!(p.panel.shown(), i.panel);
      assert!(p.notices.height <= (i.height - i.above) * NOTICES_SHARE);
      if i.panel && i.height - i.above < PAGE_HEIGHT * i.text {
        assert_eq!(p.panel, Place::Whole, "{i:?}");
      }
    }
  }

  #[test]
  fn the_button_always_shows_or_hides_the_list() {
    for i in all() {
      let (list, panel) = toggled(i);
      let after = plan(Input { list, panel, ..i });
      assert_ne!(after.list.shown(), plan(i).list.shown(), "{i:?}: {after:?}");
      assert!(
        !(after.list.shown() && panel) || !after.panel.is_over(),
        "{i:?}: {after:?}"
      );
    }
  }

  #[test]
  fn text_of_200_percent_acts_like_half_the_window() {
    for i in all().filter(|i| i.text == 1. && i.list.width.is_none()) {
      let large = Input {
        width: 2. * i.width,
        height: 2. * i.height,
        text: 2.,
        beside: 2. * i.beside,
        above: 2. * i.above,
        ..i
      };
      let twice = |p| match p {
        Place::Beside(w) => Place::Beside(2. * w),
        Place::Over(w) => Place::Over(2. * w),
        p => p,
      };
      let (one, two) = (plan(i), plan(large));
      assert_eq!([twice(one.list), twice(one.panel)], [two.list, two.panel], "{i:?}");
      assert_eq!([one.commands, one.tools], [two.commands, two.tools]);
      assert_eq!(one.history, two.history);
    }
  }

  #[test]
  fn each_rule_begins_at_its_width() {
    let open = |width, panel| Input {
      panel,
      list: List {
        drawer: true,
        ..List::default()
      },
      ..window(width, 800.)
    };
    let places = |i| {
      let p = plan(i);
      [p.list, p.panel]
    };
    use Place::*;
    assert_eq!(places(open(320., false)), [Over(320. * DRAWER_SHARE), Closed]);
    assert_eq!(places(open(672., false)), [Over(304.), Closed]);
    assert_eq!(places(open(673., false)), [Beside(248.), Closed]);
    assert_eq!(places(open(672., true)), [Closed, Whole]);
    assert_eq!(places(open(673., true)), [Beside(248.), Over(304.)]);
    assert_eq!(places(open(959., true)), [Beside(248.), Over(304.)]);
    assert_eq!(places(open(960., true)), [Beside(248.), Beside(304.)]);
    let labels = |w| (plan(window(w, 800.)).commands, plan(window(w, 800.)).tools);
    assert_eq!(labels(672.), (Labels::More, Labels::Icons));
    assert_eq!(labels(673.), (Labels::Icons, Labels::Icons));
    assert_eq!(labels(1120.), (Labels::Icons, Labels::Icons));
    assert_eq!(labels(1121.), (Labels::Named, Labels::Icons));
    assert_eq!(labels(1279.), (Labels::Named, Labels::Icons));
    assert_eq!(labels(1280.), (Labels::Named, Labels::Named));
    let touch_history = |w| {
      plan(Input {
        touch: true,
        ..window(w, 800.)
      })
      .history
    };
    assert!(!touch_history(320.));
    assert!(!touch_history(390.));
    assert!(!touch_history(447.));
    assert!(touch_history(448.));
  }

  #[test]
  fn a_wide_list_gives_way_to_a_panel_and_comes_back() {
    let mut i = window(1000., 800.);
    i.list.width = Some(480.);
    assert_eq!(plan(i).list, Place::Beside(480.));
    i.panel = true;
    assert_eq!(plan(i).list, Place::Closed);
    i.list = kept(i);
    i.panel = false;
    assert_eq!(plan(i).list, Place::Beside(480.));
  }

  #[test]
  fn a_drawer_is_closed_at_the_start_and_does_not_come_back() {
    let mut i = window(500., 800.);
    assert_eq!(plan(i).list, Place::Closed);
    i.list = toggled(i).0;
    assert!(plan(i).list.is_over());
    for go in [Input { panel: true, ..i }, Input { width: 900., ..i }] {
      let back = Input { list: kept(go), ..i };
      assert_eq!(plan(back).list, Place::Closed);
      assert!(back.list.open, "beside the page it is as it was");
    }
  }

  #[test]
  fn the_edge_stays_where_the_list_can_be() {
    let i = window(1000., 800.);
    assert_eq!(dragged(i, 10.), LIST_MIN);
    assert_eq!(dragged(i, 300.4), 300.);
    assert_eq!(dragged(i, 900.), 500.);
    assert_eq!(dragged(window(3000., 800.), 900.), LIST_MAX);
    let mut beside = Input { panel: true, ..i };
    beside.list.width = Some(dragged(beside, 900.));
    assert_eq!(beside.list.width, Some(376.));
    assert_eq!(plan(beside).list, Place::Beside(376.));
  }

  #[test]
  fn list_rows_indent_by_14_up_to_four_then_4_and_keep_room_for_the_title() {
    let wide = 300.;
    let got: Vec<_> = (0..=8).map(|d| row_indent(d, wide)).collect();
    assert_eq!(got, [0., 14., 28., 42., 56., 60., 64., 68., 72.]);
    assert_eq!(row_indent(12, wide), 88.);
    assert_eq!(row_indent(17, wide), 108.);
    for room in [50., 96., 110., 140., 200., 248.] {
      for depth in 0..=20 {
        let indent = row_indent(depth, room);
        assert!(indent >= 0., "{depth} in {room}: {indent}");
        if room >= TITLE_MIN {
          assert!(room - indent >= TITLE_MIN, "{depth} in {room}: {indent}");
        } else {
          assert_eq!(indent, 0., "{depth} in {room}: {indent}");
        }
        if depth > 0 {
          assert!(indent >= row_indent(depth - 1, room));
        }
      }
    }
  }
}
