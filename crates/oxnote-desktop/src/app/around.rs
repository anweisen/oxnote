//! What lies beside the page and over it: the page list, Sync, the settings and the messages. Where they are says
//! `oxnote_ui::layout`.

use super::*;
use gpui::DispatchPhase;

/// The room of the zoom at the lower right of the page, with that around it.
const ZOOM: gpui::Size<f32> = size(80., 48.);

impl Viewer {
  /// What decides where the page list and the panels are.
  pub(super) fn around_page(&self, window: &Window) -> layout::Input {
    let size = window.viewport_size();
    let (width, height) = (f32::from(size.width), f32::from(size.height));
    let appearance = &self.settings_file.appearance;
    let touch = self.targets.touch();
    let text = self.text_scale();
    let tools = chrome::dock_thickness(appearance.dock, touch, text);
    let top = appearance.dock == Dock::Top;
    let more = self.more && layout::commands(width, text) == Labels::More;
    layout::Input {
      width,
      height,
      text,
      touch,
      beside: if top { 0. } else { tools },
      above: self.targets.title_height_at(text)
        + if top { tools } else { 0. }
        + if more { self.targets.target_at(text) } else { 0. },
      list: List {
        width: appearance.list,
        ..self.list
      },
      panel: self.settings_open || self.sync_open && self.doc.is_some(),
    }
  }

  /// The page list over the page goes, at once: nothing else moves.
  pub(super) fn close_drawer(&mut self) {
    self.list.drawer = false;
    self.around.plan.list = Spot::Closed;
    self.redraw = true;
  }

  /// A page was chosen in the list. Whether the list lay over the page and went.
  pub(super) fn page_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
    let over = self.around.plan.list.is_over();
    if over {
      let keys = window.last_input_was_keyboard();
      self.close_drawer();
      self.move_focus(Event::PageChosen, keys, None, window, cx);
      cx.notify();
    }
    over
  }

  /// Whether a press on the page only closed the list that lay over it.
  pub(super) fn press_closes_drawer(&mut self, cx: &mut Context<Self>) -> bool {
    let over = self.around.plan.list.is_over();
    if over {
      self.close_drawer();
      self.focus_canvas = true;
      cx.notify();
    }
    over
  }

  /// The place of something at the `left` or right of the page, or over it.
  pub(super) fn at_side(&self, place: Spot, left: bool, cx: &Context<Self>) -> gpui::Div {
    let d = div().h_full();
    if let Spot::Beside(width) = place {
      return d.relative().flex_none().w(px(width));
    }
    d.absolute()
      .top_0()
      .map(|d| if left { d.left_0() } else { d.right_0() })
      .map(|d| match place {
        Spot::Over(width) => d.w(px(width)),
        _ => d.w_full(),
      })
      .bg(rgb(self.palette().panel))
      .shadow_lg()
      .child(over_probe(cx.entity(), Over::Takes))
  }

  pub(super) fn page_list(&mut self, place: Spot, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
    let (Spot::Beside(width) | Spot::Over(width)) = place else {
      return None;
    };
    let list = self.tree_pane.show(self.tree_state(width, window), window);
    let line = self.palette().edge;
    let edge = || {
      div()
        .id("list-edge")
        .absolute()
        .top_0()
        .right_0()
        .h_full()
        // beside the rows, and not over the page: there the canvas of Windows gets the pointer
        .w(px(5.))
        .cursor_col_resize()
        .when(self.list_edge.is_some(), |d| d.bg(rgb(line)))
        .hover(move |d| d.bg(rgb(line)))
        .on_mouse_down(
          MouseButton::Left,
          cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            window.prevent_default();
            if e.click_count == 2 {
              this.settings_file.appearance.list = None;
              this.settings_file.save(&this.settings);
            } else {
              this.list_edge = Some(px(width) - e.position.x);
            }
            cx.notify();
          }),
        )
    };
    let d = self
      .at_side(place, true, cx)
      .child(bounds_probe(self.list_bounds.clone()));
    let d = d.child(list).when(!place.is_over(), |d| d.child(edge()));
    Some(d.into_any_element())
  }

  /// Follows the mouse with the edge of the page list wherever it goes, until it is let go.
  pub(super) fn dragging(edge: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
    let viewer = cx.weak_entity();
    let over = viewer.clone();
    canvas(
      |_, _, _| (),
      move |_, (), window, _| {
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
          if phase != DispatchPhase::Capture {
            return;
          }
          cx.stop_propagation();
          let _ = viewer.update(cx, |this, cx| {
            if e.pressed_button != Some(MouseButton::Left) {
              return this.let_list_go(cx);
            }
            let now = this.around_page(window);
            this.settings_file.appearance.list = Some(layout::dragged(now, f32::from(e.position.x + edge)));
            cx.notify();
          });
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
          if phase == DispatchPhase::Capture {
            let _ = over.update(cx, |this, cx| this.let_list_go(cx));
          }
        });
      },
    )
    .absolute()
    .size_0()
  }

  pub(super) fn let_list_go(&mut self, cx: &mut Context<Self>) {
    if self.list_edge.take().is_some() {
      self.settings_file.save(&self.settings);
      self.targets.settle(self.pointer_pressed());
      cx.notify();
    }
  }

  /// Settings or Sync, whichever is open.
  pub(super) fn panel(&self, place: Spot, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
    let panel = if self.settings_open {
      self.settings_panel(window, cx).into_any_element()
    } else if self.around.sync && self.doc.is_some() {
      self.sync_panel(cx).into_any_element()
    } else {
      return None;
    };
    place
      .shown()
      .then(|| self.at_side(place, false, cx).child(panel).into_any_element())
  }

  /// What happened, over the lower edge of the page. It scrolls rather than cover the page in a low window.
  pub(super) fn messages(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    let (a, p) = (&self.around, self.palette());
    if !a.messages() {
      return None;
    }
    let most = a.plan.notices;
    let beside = |place| match place {
      Spot::Beside(width) => width,
      _ => 0.,
    };
    let now = self.around_page(window);
    let page = now.width - now.beside - beside(a.plan.list) - beside(a.plan.panel);
    let zoom = size(ZOOM.width * now.text, ZOOM.height * now.text);
    // in the middle of the page, and above the zoom where they could reach it
    let bottom = if page < most.width + 2. * zoom.width {
      zoom.height
    } else {
      12.
    };
    let messages = div()
      .id("messages")
      .max_h(px(most.height))
      .overflow_y_scroll()
      .flex()
      .flex_col()
      .when_some(a.trace_note.clone(), |d, note| {
        d.child(div().flex_none().px_2().py_1().child(note))
      })
      .when_some(a.close_error.clone(), |d, message| {
        let give_up = cx.listener(|this, _, window, cx| this.give_up(window, cx));
        let button = p
          .wraps(p.button("give-up", msg::close_lose(self.lang)))
          .on_press("give-up", give_up);
        #[cfg(gui_test)]
        let button = automation::layout::button(button, "give-up", 2., automation::layout::Text::Told); // i18n-ok: control id
        d.child(
          div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_start()
            .gap_2()
            .px_2()
            .text_color(rgb(p.warning))
            .child(div().flex_1().min_w(px(120.)).py(px(7.)).child(message))
            .child(button.relative().child(bounds_probe(self.give_up_button.clone()))),
        )
      })
      .when_some(a.failure.clone(), |d, message| {
        let shown = message.text.clone();
        let dismiss = cx.listener(move |this, _, _, cx| {
          this.failures.remove(&shown);
          cx.notify();
        });
        d.child(p.banner(
          self.lang,
          ["failure", "dismiss-failure"],
          message,
          self.banners[0].clone(),
          dismiss,
        ))
      })
      .when_some(a.notice.clone(), |d, message| {
        let shown = message.text.clone();
        let dismiss = cx.listener(move |this, _, _, cx| {
          this.notices.remove(&shown);
          cx.notify();
        });
        d.child(p.banner(
          self.lang,
          ["notice", "dismiss-notice"],
          message,
          self.banners[1].clone(),
          dismiss,
        ))
      });
    Some(
      div()
        .absolute()
        .bottom(px(bottom))
        .left_0()
        .w_full()
        .px(px(12.))
        .flex()
        .justify_center()
        .child(
          div()
            .relative()
            .min_w_0()
            .max_w(px(most.width))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(rgb(p.raised))
            .border_1()
            .border_color(rgb(p.line))
            .child(over_probe(cx.entity(), Over::Takes))
            .child(bounds_probe(self.messages_bounds.clone()))
            .child(messages),
        ),
    )
  }
}
