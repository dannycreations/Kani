use gpui_kit::{
  component::{checkbox::Checkbox, h_flex, input::Input, v_flex, Disableable},
  div,
  prelude::*,
  px, Context, IntoElement, ParentElement, Styled,
};

use crate::{
  core::queue::AppState,
  gui::{blur_on_click_outside, RenderApp},
};

impl RenderApp {
  pub(super) fn render_settings_panel(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let is_running = state.is_running;
    let enable_parallel = state.enable_parallel;

    v_flex()
      .gap_4()
      .flex_grow(1.0)
      .h_full()
      .child(
        h_flex()
          .gap_4()
          .items_center()
          .child(div().child("ffmpeg executable path:"))
          .child(
            div()
              .id("ffmpeg_path_input_wrapper")
              .flex_grow(1.0)
              .child(Input::new(&self.ffmpeg_path_state).disabled(is_running))
              .on_mouse_down_out(blur_on_click_outside(
                self.ffmpeg_path_state.clone(),
              )),
          ),
      )
      .child(
        h_flex()
          .gap_4()
          .items_center()
          .child(
            Checkbox::new("enable_parallel")
              .checked(enable_parallel)
              .label("Enable parallel rendering")
              .disabled(is_running)
              .on_click(cx.listener(|this, checked, _, cx| {
                this.state.lock().unwrap().enable_parallel = *checked;
                cx.notify();
              })),
          )
          .when(enable_parallel, |this| {
            this.child(
              h_flex()
                .gap_2()
                .items_center()
                .child(div().child("Parallel jobs:"))
                .child(
                  div()
                    .id("parallel_jobs_input_wrapper")
                    .w(px(60.0))
                    .child(
                      Input::new(&self.parallel_jobs_state)
                        .disabled(is_running),
                    )
                    .on_mouse_down_out(blur_on_click_outside(
                      self.parallel_jobs_state.clone(),
                    )),
                ),
            )
          }),
      )
  }
}
