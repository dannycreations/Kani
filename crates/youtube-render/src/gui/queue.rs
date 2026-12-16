use std::{fs, path::Path, sync::Arc, time::Duration};

use gpui_kit::{
  component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    progress::Progress,
    scroll::ScrollableElement as _,
    v_flex, ActiveTheme, Disableable,
  },
  div,
  prelude::*,
  px, AsyncApp, AsyncWindowContext, Context, Entity, FontWeight, IntoElement,
  ParentElement, SharedString, Styled, WeakEntity, Window,
};
use rfd::FileDialog;

use crate::{
  core::{
    assets::IconName,
    queue::{AppState, QueueItem, QueueItemStatus},
  },
  ffmpeg::{settings::TrackConfig, AudioSettings, Preset},
  gui::{blur_on_click_outside, confirm_action, RenderApp},
};

impl RenderApp {
  pub(super) fn render_queue_panel(
    &self,
    window: &Window,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let is_running = state.is_running;
    let use_two_columns = window.viewport_size().width > px(600.0);

    let start_stop_btn = if is_running {
      Button::new("stop")
        .danger()
        .icon(IconName::Stop)
        .compact()
        .tooltip("Stop")
        .on_click(cx.listener(|this, _, _, cx| {
          if confirm_action(
            "Confirm Stop",
            "Rendering is currently in progress. Are you sure you want to stop?",
          ) {
            this.state.lock().unwrap().stop();
            cx.notify();
          }
        }))
    } else {
      Button::new("start")
        .success()
        .icon(IconName::Play)
        .compact()
        .tooltip("Start")
        .disabled(!state.has_pending())
        .on_click(cx.listener(|this, _, _, cx| {
          AppState::start(&this.state);

          // Poll state until rendering stops so progress updates smoothly.
          let state_clone = Arc::clone(&this.state);
          cx.spawn(move |view: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
              let mut last_auto_selected = None;
              loop {
                let (is_running, active_id) = {
                  let state = state_clone.lock().unwrap();
                  let active_id =
                    state.active_processes.last().map(|(id, _)| *id);
                  (state.is_running, active_id)
                };

                if view
                  .update(&mut cx, |this, cx| {
                    if let Some(id) = active_id {
                      if last_auto_selected != Some(id) {
                        this.selected_job_id = Some(id);
                        last_auto_selected = Some(id);
                      }
                    }
                    cx.notify();
                  })
                  .is_err()
                {
                  break;
                }

                if !is_running {
                  break;
                }
                cx.background_executor()
                  .timer(Duration::from_millis(100))
                  .await;
              }
            }
          })
          .detach();

          cx.notify();
        }))
    };

    let add_files_btn = Button::new("add_files")
      .icon(IconName::Plus)
      .compact()
      .tooltip("Add Video Files")
      .on_click(cx.listener(|_, _, _, cx| {
        cx.spawn(move |view: WeakEntity<Self>, cx: &mut AsyncApp| {
          let mut cx = cx.clone();
          async move {
            let Some(files) = FileDialog::new()
              .add_filter(
                "Video Files",
                &["mkv", "mp4", "avi", "mov", "webm", "flv"],
              )
              .pick_files()
            else {
              return;
            };
            let _ = view.update(&mut cx, |this, cx| {
              let mut state = this.state.lock().unwrap();
              for file in files {
                state.add_file(file.to_string_lossy().into_owned());
              }
              cx.notify();
            });
          }
        })
        .detach();
      }));

    let has_finished = state.queue.iter().any(|item| item.status.is_finished());

    let clear_completed_btn = Button::new("clear_completed")
      .warning()
      .icon(IconName::Check)
      .compact()
      .tooltip("Clear Completed")
      .disabled(!has_finished)
      .on_click(cx.listener(|this, _, _, cx| {
        let mut state = this.state.lock().unwrap();
        state.clear_completed();
        if let Some((expanded_id, _)) = &this.expanded_job {
          if state.item(*expanded_id).is_none() {
            this.expanded_job = None;
          }
        }
        if let Some(selected_id) = this.selected_job_id {
          if state.item(selected_id).is_none() {
            this.selected_job_id = None;
          }
        }
        cx.notify();
      }));

    let clear_all_btn = Button::new("clear_all")
      .danger()
      .icon(IconName::Delete)
      .compact()
      .tooltip("Clear All")
      .disabled(state.queue.is_empty())
      .on_click(cx.listener(|this, _, _, cx| {
        this.state.lock().unwrap().clear_all();
        this.expanded_job = None;
        this.selected_job_id = None;
        cx.notify();
      }));

    let queue_len = state.queue.len();
    let mut queue_items = Vec::with_capacity(queue_len);
    for (item_idx, item) in state.queue.iter().enumerate() {
      queue_items.push(
        self.render_queue_item(item, item_idx, queue_len, is_running, cx),
      );
    }

    let left_col = v_flex()
      .gap_2()
      .h_full()
      .min_w_0()
      .min_h_0()
      .child(
        div()
          .font_weight(FontWeight::BOLD)
          .text_lg()
          .child("Job Queue"),
      )
      .child(
        h_flex()
          .gap_2()
          .child(add_files_btn)
          .child(start_stop_btn)
          .child(clear_completed_btn)
          .child(clear_all_btn),
      )
      .child(div().h(px(1.0)).w_full().bg(cx.theme().border))
      .child(
        v_flex()
          .flex_1()
          .min_w_0()
          .min_h_0()
          .overflow_y_scrollbar()
          .gap_2()
          .when(queue_items.is_empty(), |this| {
            this.child(
              div()
                .text_color(cx.theme().muted_foreground)
                .child("Queue is empty. Add video files to begin."),
            )
          })
          .children(queue_items),
      );

    let right_col = self.render_logs_panel(state, cx);

    let (container, left_wrap, right_wrap) = if use_two_columns {
      (
        h_flex(),
        v_flex().flex_1().min_w_0().min_h_0().h_full(),
        v_flex().flex_1().min_w_0().min_h_0().h_full(),
      )
    } else {
      (
        v_flex(),
        v_flex().w_full().min_w_0().h(px(250.0)),
        v_flex()
          .w_full()
          .min_w_0()
          .min_h_0()
          .flex_grow(1.0)
          .h_full(),
      )
    };

    container
      .w_full()
      .flex_grow(1.0)
      .min_w_0()
      .min_h_0()
      .h_full()
      .gap_4()
      .child(left_wrap.child(left_col))
      .child(right_wrap.child(right_col))
  }

  fn swap_tracks(
    &mut self,
    id: usize,
    track_idx: usize,
    other_idx: usize,
    window: &mut Window,
    cx: &mut Context<Self>,
  ) {
    {
      let mut state = self.state.lock().unwrap();
      if let Some(item) = state.item_mut(id) {
        if other_idx < item.settings.tracks.len() {
          item.settings.tracks.swap(track_idx, other_idx);
        }
      }
    }
    self.expand_job(id, window, cx);
    cx.notify();
  }

  fn render_queue_item(
    &self,
    item: &QueueItem,
    item_idx: usize,
    queue_len: usize,
    is_running: bool,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let id = item.id;
    let is_selected = self.selected_job_id == Some(id);
    let is_expanded = self.is_expanded(id);
    let is_first = item_idx == 0;
    let is_last = item_idx + 1 == queue_len;

    let filename = Path::new(&*item.input_path)
      .file_name()
      .and_then(|f| f.to_str())
      .unwrap_or(&item.input_path);
    let display_name = format!("{}. {}", item_idx + 1, filename);

    let header_actions = self.render_queue_item_header_actions(
      item,
      is_expanded,
      is_first,
      is_last,
      cx,
    );
    let settings_panel = self.render_queue_item_settings(item, is_running, cx);
    let progress_panel = self.render_queue_item_progress(item, cx);

    v_flex()
      .p_2()
      .rounded_md()
      .border_1()
      .border_color(if is_selected {
        cx.theme().accent
      } else {
        cx.theme().border
      })
      .bg(if is_selected {
        cx.theme().accent.opacity(0.1)
      } else {
        cx.theme().transparent
      })
      .child(
        h_flex()
          .justify_between()
          .items_center()
          .gap_2()
          .child(
            div()
              .id(("filename", id))
              .cursor_pointer()
              .flex_1()
              .min_w_0()
              .text_sm()
              .child(display_name)
              .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_job_id = Some(id);
                cx.notify();
              })),
          )
          .child(header_actions),
      )
      .when_some(settings_panel, |this, panel| this.child(panel))
      .when_some(progress_panel, |this, panel| this.child(panel))
  }

  fn render_preset_row(
    &self,
    id: usize,
    item_settings: &AudioSettings,
    controls_disabled: bool,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let mut presets = h_flex()
      .gap_2()
      .items_center()
      .child(div().text_xs().child("Preset:"));

    for (preset_idx, preset) in Preset::builtins().iter().enumerate() {
      let preset_settings = AudioSettings::from_preset(preset);
      let is_active_preset = *item_settings == preset_settings;
      presets = presets.child(
        Button::new(SharedString::from(format!("preset_{id}_{preset_idx}")))
          .label(preset.name)
          .compact()
          .when(is_active_preset, |b| b.primary())
          .disabled(controls_disabled)
          .on_click(cx.listener(move |this, _, window, cx| {
            {
              let mut state = this.state.lock().unwrap();
              if let Some(item) = state.item_mut(id) {
                item.settings =
                  AudioSettings::from_preset(&Preset::builtins()[preset_idx]);
              }
            }
            this.expand_job(id, window, cx);
            cx.notify();
          })),
      );
    }

    let export_btn = Button::new(SharedString::from(format!("export_{id}")))
      .icon(IconName::ExternalLink)
      .compact()
      .tooltip("Export Preset")
      .disabled(controls_disabled)
      .on_click(cx.listener(move |this, _, _, cx| {
        let Some(ini_content) = this
          .state
          .lock()
          .unwrap()
          .item(id)
          .map(|item| item.settings.to_ini())
        else {
          return;
        };
        cx.spawn(move |_, _: &mut AsyncApp| async move {
          let file = FileDialog::new()
            .add_filter("INI files", &["ini"])
            .set_file_name("preset.ini")
            .save_file();
          if let Some(path) = file {
            let _ = fs::write(path, ini_content);
          }
        })
        .detach();
      }));

    let import_btn = Button::new(SharedString::from(format!("import_{id}")))
      .icon(IconName::FolderOpen)
      .compact()
      .tooltip("Import Preset")
      .disabled(controls_disabled)
      .on_click(cx.listener(move |_, _, window, cx| {
        cx.spawn_in(
          window,
          move |view: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
            let mut cx = cx.clone();
            async move {
              let Some(file) = FileDialog::new()
                .add_filter("INI files", &["ini"])
                .pick_file()
              else {
                return;
              };
              let Ok(content) = fs::read_to_string(&file) else {
                return;
              };
              let Ok(new_settings) = AudioSettings::from_ini(&content) else {
                return;
              };
              let _ = view.update_in(&mut cx, |this, window, cx| {
                {
                  let mut state = this.state.lock().unwrap();
                  if let Some(item) = state.item_mut(id) {
                    item.settings = new_settings;
                  }
                }
                if this.is_expanded(id) {
                  this.expand_job(id, window, cx);
                }
                cx.notify();
              });
            }
          },
        )
        .detach();
      }));

    presets.child(export_btn).child(import_btn)
  }

  fn render_track_list(
    &self,
    id: usize,
    tracks: &[TrackConfig],
    controls_disabled: bool,
    inputs: &[Entity<InputState>],
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let track_count = tracks.len();
    let mut tracks_container = v_flex().gap_1();
    for (track_idx, track_config) in tracks.iter().enumerate() {
      let is_first = track_idx == 0;
      let is_last = track_idx + 1 == track_count;

      let mut row = h_flex().gap_2().items_center().child(
        div().w(px(180.0)).text_xs().child(format!(
          "{}. {} track offset (dB):",
          track_idx, &*track_config.name,
        )),
      );

      if let Some(track_input) = inputs.get(track_idx) {
        row = row.child(
          div()
            .id(SharedString::from(format!("track_input_{id}_{track_idx}")))
            .w(px(50.0))
            .child(Input::new(track_input).disabled(controls_disabled))
            .on_mouse_down_out(blur_on_click_outside(track_input.clone())),
        );
      }

      row = row
        .child(
          Button::new(SharedString::from(format!("track_up_{id}_{track_idx}")))
            .icon(IconName::ArrowUp)
            .compact()
            .tooltip("Move Track Up")
            .disabled(controls_disabled || is_first)
            .on_click(cx.listener(move |this, _, window, cx| {
              if track_idx > 0 {
                this.swap_tracks(id, track_idx, track_idx - 1, window, cx);
              }
            })),
        )
        .child(
          Button::new(SharedString::from(format!(
            "track_down_{id}_{track_idx}"
          )))
          .icon(IconName::ArrowDown)
          .compact()
          .tooltip("Move Track Down")
          .disabled(controls_disabled || is_last)
          .on_click(cx.listener(move |this, _, window, cx| {
            this.swap_tracks(id, track_idx, track_idx + 1, window, cx);
          })),
        );

      tracks_container = tracks_container.child(row);
    }
    tracks_container
  }

  fn render_queue_item_settings(
    &self,
    item: &QueueItem,
    is_running: bool,
    cx: &mut Context<Self>,
  ) -> Option<impl IntoElement> {
    let id = item.id;
    let inputs = self.expanded_inputs(id)?;
    let single_track = item.settings.single_track;
    let controls_disabled = is_running || !item.status.is_pending();

    let preset_row =
      self.render_preset_row(id, &item.settings, controls_disabled, cx);
    let tracks_container = self.render_track_list(
      id,
      &item.settings.tracks,
      controls_disabled,
      inputs,
      cx,
    );

    Some(
      v_flex()
        .mt_2()
        .gap_2()
        .p_2()
        .rounded_sm()
        .bg(cx.theme().accent.opacity(0.02))
        .child(preset_row)
        .child(div().h(px(1.0)).w_full().bg(cx.theme().border))
        .child(
          Checkbox::new(("single_track", id))
            .checked(single_track)
            .label("Single Audio Track (Loudnorm Only)")
            .disabled(controls_disabled)
            .on_click(cx.listener(move |this, checked, _, cx| {
              let mut state = this.state.lock().unwrap();
              if let Some(item) = state.item_mut(id) {
                item.settings.single_track = *checked;
              }
              cx.notify();
            })),
        )
        .when(!single_track, |this| this.child(tracks_container)),
    )
  }

  fn render_queue_item_status(
    &self,
    status: &QueueItemStatus,
    cx: &Context<Self>,
  ) -> impl IntoElement {
    let (color, text): (_, SharedString) = match status {
      QueueItemStatus::Pending => (cx.theme().warning, "Pending".into()),
      QueueItemStatus::Processing { step, percent, .. } => (
        cx.theme().info,
        format!("{} ({:.0}%)", step, percent * 100.0).into(),
      ),
      QueueItemStatus::Completed => (cx.theme().success, "Completed".into()),
      QueueItemStatus::Failed(_) => (cx.theme().danger, "Failed".into()),
      QueueItemStatus::Cancelled => {
        (cx.theme().muted_foreground, "Cancelled".into())
      }
    };
    div().text_color(color).text_xs().child(text)
  }

  fn render_queue_item_header_actions(
    &self,
    item: &QueueItem,
    is_expanded: bool,
    is_first: bool,
    is_last: bool,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let id = item.id;
    let is_pending = item.status.is_pending();

    h_flex()
      .gap_2()
      .items_center()
      .child(self.render_queue_item_status(&item.status, cx))
      .when(is_pending, |this| {
        this
          .child(
            Button::new(("up", id))
              .icon(IconName::ArrowUp)
              .compact()
              .tooltip("Move Up")
              .disabled(is_first)
              .on_click(cx.listener(move |this, _, _, cx| {
                this.state.lock().unwrap().move_item(id, -1);
                cx.notify();
              })),
          )
          .child(
            Button::new(("down", id))
              .icon(IconName::ArrowDown)
              .compact()
              .tooltip("Move Down")
              .disabled(is_last)
              .on_click(cx.listener(move |this, _, _, cx| {
                this.state.lock().unwrap().move_item(id, 1);
                cx.notify();
              })),
          )
      })
      .child(
        Button::new(("toggle_settings", id))
          .icon(if is_expanded {
            IconName::ChevronUp
          } else {
            IconName::Settings
          })
          .compact()
          .tooltip(if is_expanded {
            "Collapse Settings"
          } else {
            "Settings"
          })
          .on_click(cx.listener(move |this, _, window, cx| {
            if this.is_expanded(id) {
              this.expanded_job = None;
            } else {
              this.expand_job(id, window, cx);
            }
            cx.notify();
          })),
      )
      .child(
        Button::new(("remove", id))
          .danger()
          .icon(IconName::Delete)
          .compact()
          .tooltip("Delete")
          .on_click(cx.listener(move |this, _, _, cx| {
            let is_active = this.state.lock().unwrap().is_job_active(id);
            let should_remove = !is_active
              || confirm_action(
                "Confirm Delete",
                "This video is currently being rendered. Are you sure you want to delete it?",
              );
            if should_remove {
              this.state.lock().unwrap().remove_item(id);
              if this.selected_job_id == Some(id) {
                this.selected_job_id = None;
              }
              if this.is_expanded(id) {
                this.expanded_job = None;
              }
              cx.notify();
            }
          })),
      )
  }

  fn render_queue_item_progress(
    &self,
    item: &QueueItem,
    cx: &Context<Self>,
  ) -> Option<impl IntoElement> {
    let QueueItemStatus::Processing {
      percent,
      speed,
      time_str,
      ..
    } = &item.status
    else {
      return None;
    };
    let speed = speed.as_deref().filter(|s| !s.is_empty());
    let time_str = time_str.as_deref().filter(|s| !s.is_empty());

    Some(
      v_flex()
        .mt_2()
        .gap_1()
        .child(
          Progress::new(("progress", item.id))
            .bg(cx.theme().info)
            .value(*percent * 100.0),
        )
        .child(
          h_flex()
            .justify_end()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
              h_flex()
                .gap_2()
                .when_some(speed, |this, s| this.child(format!("Speed: {}", s)))
                .when_some(time_str, |this, t| {
                  this.child(format!("Time: {}", t))
                }),
            ),
        ),
    )
  }
}
