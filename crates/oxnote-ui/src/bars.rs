//! The commands of the title bar: their order, their icons, and which of them have their name beside it. Where they are
//! in a window of a size says [`Plan::command`].

use crate::icons::Icon;
use crate::layout::{Labels, Plan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
  OpenFolder,
  OpenFile,
  Insert,
  ReplacePdf,
  /// On the web.
  Save,
  Undo,
  Redo,
  FitWidth,
}

impl Command {
  /// From the left, and under "More" from the top. A host leaves out what it does not have.
  pub const ALL: [Self; 8] = [
    Self::OpenFolder,
    Self::OpenFile,
    Self::Insert,
    Self::ReplacePdf,
    Self::Save,
    Self::Undo,
    Self::Redo,
    Self::FitWidth,
  ];

  pub const fn icon(self) -> Icon {
    match self {
      Self::OpenFolder => Icon::Folder,
      Self::OpenFile => Icon::File,
      Self::Insert => Icon::Insert,
      Self::ReplacePdf => Icon::Replace,
      Self::Save => Icon::Save,
      Self::Undo => Icon::Undo,
      Self::Redo => Icon::Redo,
      Self::FitWidth => Icon::Fit,
    }
  }

  /// Whether its name stands beside the icon where there is room. The others are known by their icon.
  pub const fn named(self) -> bool {
    !matches!(self, Self::Undo | Self::Redo | Self::FitWidth)
  }
}

impl Plan {
  /// How the title bar shows a command.
  pub fn command(&self, command: Command) -> Labels {
    match self.commands {
      Labels::Named if !command.named() => Labels::Icons,
      // used while writing, so they are the last ones to go
      Labels::More if self.history && matches!(command, Command::Undo | Command::Redo) => Labels::Icons,
      labels => labels,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::layout::{Input, plan};

  fn at(width: f32, text: f32, touch: bool) -> [Labels; 8] {
    let plan = plan(Input {
      width,
      height: 800.,
      text,
      touch,
      ..Input::default()
    });
    Command::ALL.map(|c| plan.command(c))
  }

  #[test]
  fn commands_give_way_from_names_to_icons_to_more() {
    use Labels::*;
    for text in [1., 1.5, 2.] {
      let at = |width: f32| at(width * text, text, false);
      assert_eq!(at(1121.), [Named, Named, Named, Named, Named, Icons, Icons, Icons]);
      assert_eq!(at(1120.), [Icons; 8]);
      assert_eq!(at(673.), [Icons; 8]);
      assert_eq!(at(672.), [More, More, More, More, More, Icons, Icons, More]);
      assert_eq!(at(360.), at(672.));
      assert_eq!(at(359.), [More; 8]);
      let touch = |width: f32| at_touch(width * text, text);
      assert_eq!(touch(448.), [More, More, More, More, More, Icons, Icons, More]);
      assert_eq!(touch(447.), [More; 8]);
      assert_eq!(touch(390.), [More; 8]);
    }
  }

  fn at_touch(width: f32, text: f32) -> [Labels; 8] {
    at(width, text, true)
  }

  #[test]
  fn a_wider_window_takes_nothing_away() {
    let room = |l: &Labels| match l {
      Labels::More => 0,
      Labels::Icons => 1,
      Labels::Named => 2,
    };
    for touch in [false, true] {
      for text in [1., 1.5, 2.] {
        for width in 240..3840 {
          let [narrow, wide] = [0., 1.].map(|more| at(width as f32 + more, text, touch));
          assert!(
            narrow.iter().zip(&wide).all(|(a, b)| room(a) <= room(b)),
            "{width} at {text} (touch={touch})"
          );
        }
      }
    }
  }

  /// The bar of the web is written by hand.
  #[test]
  fn the_page_has_the_commands_in_this_order() {
    let page = include_str!("../../../web/index.html");
    let (_, bar) = page.split_once("<div class=\"commands\">").unwrap();
    let (bar, _) = bar.split_once("</div>").unwrap();
    let icons: Vec<_> = bar
      .split("data-icon=\"")
      .skip(1)
      .map(|v| v.split_once('"').unwrap().0)
      .collect();
    let all = Command::ALL.into_iter().filter(|c| *c != Command::ReplacePdf);
    assert_eq!(icons, all.map(|c| c.icon().name()).collect::<Vec<_>>());
  }
}
