use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};

struct Hello;

impl Render for Hello {
  fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
    div()
      .size_full()
      .bg(rgb(0x303030))
      .text_color(rgb(0xffffff))
      .child("hello gpui")
  }
}

fn main() {
  gpui_platform::application().run(|cx: &mut App| {
    let bounds = Bounds::centered(None, size(px(400.), px(300.)), cx);
    cx.open_window(
      WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
      },
      |_, cx| cx.new(|_| Hello),
    )
    .unwrap();
  });
}
