use std::{fmt::Write as _, sync::Arc, time::Duration};

use gpui_kit::{
  component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    v_flex, ActiveTheme,
  },
  div,
  prelude::*,
  px, AsyncApp, ClipboardItem, Context, FontWeight, IntoElement, ParentElement,
  SharedString, Styled, WeakEntity,
};

use crate::{
  core::{
    assets::IconName,
    queue::{AppState, QueueItemStatus},
  },
  gui::RenderApp,
};

impl RenderApp {
  pub(super) fn render_logs_panel(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let target_id = self
      .selected_job_id
      .or_else(|| state.active_processes.first().map(|(id, _)| *id));

    let display_job = target_id.and_then(|id| state.item(id));

    let copy_btn = display_job.and_then(|job| {
      let has_error = matches!(&job.status, QueueItemStatus::Failed(_));
      if !has_error && job.logs.is_empty() {
        return None;
      }
      let job_id = job.id;
      let is_copied = self.copied_logs_job == Some(job_id);
      Some(
        Button::new("copy_logs")
          .compact()
          .when(is_copied, |b| {
            b.success().icon(IconName::Check).label("Copied")
          })
          .when(!is_copied, |b| b.label("Copy"))
          .tooltip("Copy Job Logs")
          .on_click(cx.listener(move |this, _, _, cx| {
            let text = {
              let state = this.state.lock().unwrap();
              let Some(job) = state.item(job_id) else {
                return;
              };
              let mut text = String::new();
              if let QueueItemStatus::Failed(err) = &job.status {
                let _ = writeln!(text, "Error: {}", &**err);
              }
              for line in &job.logs {
                let _ = writeln!(text, "{}", &**line);
              }
              text.pop();
              text
            };
            if text.is_empty() {
              return;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            this.copied_logs_job = Some(job_id);
            cx.notify();

            cx.spawn(move |view: WeakEntity<Self>, cx: &mut AsyncApp| {
              let mut cx = cx.clone();
              async move {
                cx.background_executor()
                  .timer(Duration::from_millis(1500))
                  .await;
                let _ = view.update(&mut cx, |this, cx| {
                  if this.copied_logs_job == Some(job_id) {
                    this.copied_logs_job = None;
                    cx.notify();
                  }
                });
              }
            })
            .detach();
          })),
      )
    });

    v_flex()
      .gap_2()
      .h_full()
      .min_w_0()
      .min_h_0()
      .child(
        h_flex()
          .w_full()
          .min_w_0()
          .justify_between()
          .items_center()
          .child(
            div()
              .font_weight(FontWeight::BOLD)
              .text_lg()
              .child("Job Logs"),
          )
          .when_some(copy_btn, |this, btn| this.child(btn)),
      )
      .child(div().h(px(1.0)).w_full().bg(cx.theme().border))
      .child(if let Some(job) = display_job {
        v_flex()
          .gap_2()
          .flex_grow(1.0)
          .h_full()
          .min_w_0()
          .min_h_0()
          .when_some(
            match &job.status {
              QueueItemStatus::Failed(err) => Some(Arc::clone(err)),
              _ => None,
            },
            |this, err| {
              this.child(
                div()
                  .w_full()
                  .min_w_0()
                  .text_color(cx.theme().danger)
                  .text_sm()
                  .child(format!("Error: {}", &*err)),
              )
            },
          )
          .child(
            v_flex()
              .flex_grow(1.0)
              .h_full()
              .min_w_0()
              .min_h_0()
              .overflow_scrollbar()
              .bg(cx.theme().accent.opacity(0.05))
              .p_2()
              .rounded_md()
              .border_1()
              .border_color(cx.theme().border)
              .when(job.logs.is_empty(), |this| {
                this.child(
                  div()
                    .text_color(cx.theme().muted_foreground)
                    .text_xs()
                    .child("No logs yet."),
                )
              })
              .children(job.logs.iter().map(|line| {
                div()
                  .text_xs()
                  .child(SharedString::from(line.as_ref()))
              })),
          )
      } else {
        v_flex()
          .flex_grow(1.0)
          .min_w_0()
          .min_h_0()
          .justify_center()
          .items_center()
          .gap_2()
          .child(div().child("No item selected."))
          .child(
            div()
              .text_color(cx.theme().muted_foreground)
              .text_xs()
              .child("Click on an item in the queue to view its logs and output path here."),
          )
      })
  }
}
