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
  px, AnyElement, AsyncApp, AsyncWindowContext, Context, Entity, FontWeight,
  IntoElement, ParentElement, SharedString, Styled, WeakEntity, Window,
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
  #[inline(never)]
  pub(super) fn render_queue_panel(
    &self,
    window: &Window,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let use_two_columns = window.viewport_size().width > px(600.0);
    let left_col = self.render_queue_column(state, cx);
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
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_column(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let toolbar = self.render_queue_toolbar(state, cx);
    let list = self.render_queue_list(state, cx);

    v_flex()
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
      .child(toolbar)
      .child(div().h(px(1.0)).w_full().bg(cx.theme().border))
      .child(list)
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_toolbar(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let add_files_btn = self.render_add_files_button(cx);
    let start_stop_btn = self.render_start_stop_button(state, cx);
    let clear_completed_btn = self.render_clear_completed_button(state, cx);
    let clear_all_btn = self.render_clear_all_button(state, cx);

    h_flex()
      .gap_2()
      .child(add_files_btn)
      .child(start_stop_btn)
      .child(clear_completed_btn)
      .child(clear_all_btn)
      .into_any_element()
  }

  #[inline(never)]
  fn render_start_stop_button(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    if state.is_running {
      return Button::new("stop")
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
        .into_any_element();
    }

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
      .into_any_element()
  }

  #[inline(never)]
  fn render_add_files_button(&self, cx: &mut Context<Self>) -> AnyElement {
    Button::new("add_files")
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_clear_completed_button(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let has_finished = state.queue.iter().any(|item| item.status.is_finished());

    Button::new("clear_completed")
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_clear_all_button(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    Button::new("clear_all")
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_list(
    &self,
    state: &AppState,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let is_running = state.is_running;
    let queue_len = state.queue.len();
    let mut queue_items = Vec::with_capacity(queue_len);
    for (item_idx, item) in state.queue.iter().enumerate() {
      queue_items.push(
        self.render_queue_item(item, item_idx, queue_len, is_running, cx),
      );
    }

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
      .children(queue_items)
      .into_any_element()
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

  #[inline(never)]
  fn render_queue_item(
    &self,
    item: &QueueItem,
    item_idx: usize,
    queue_len: usize,
    is_running: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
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
      .into_any_element()
  }

  #[inline(never)]
  fn render_preset_button(
    &self,
    id: usize,
    preset_idx: usize,
    name: &'static str,
    is_active: bool,
    disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    Button::new(SharedString::from(format!("preset_{id}_{preset_idx}")))
      .label(name)
      .compact()
      .when(is_active, |b| b.primary())
      .disabled(disabled)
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_export_button(
    &self,
    id: usize,
    disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    Button::new(SharedString::from(format!("export_{id}")))
      .icon(IconName::ExternalLink)
      .compact()
      .tooltip("Export Preset")
      .disabled(disabled)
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_import_button(
    &self,
    id: usize,
    disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    Button::new(SharedString::from(format!("import_{id}")))
      .icon(IconName::FolderOpen)
      .compact()
      .tooltip("Import Preset")
      .disabled(disabled)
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_preset_row(
    &self,
    id: usize,
    item_settings: &AudioSettings,
    controls_disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let mut preset_buttons = Vec::with_capacity(Preset::builtins().len());
    for (preset_idx, preset) in Preset::builtins().iter().enumerate() {
      let is_active = *item_settings == AudioSettings::from_preset(preset);
      preset_buttons.push(self.render_preset_button(
        id,
        preset_idx,
        preset.name,
        is_active,
        controls_disabled,
        cx,
      ));
    }

    let export_btn = self.render_export_button(id, controls_disabled, cx);
    let import_btn = self.render_import_button(id, controls_disabled, cx);

    h_flex()
      .gap_2()
      .items_center()
      .child(div().text_xs().child("Preset:"))
      .children(preset_buttons)
      .child(export_btn)
      .child(import_btn)
      .into_any_element()
  }

  #[inline(never)]
  #[allow(clippy::too_many_arguments)]
  fn render_track_row(
    &self,
    id: usize,
    track_idx: usize,
    track_config: &TrackConfig,
    track_input: Option<&Entity<InputState>>,
    is_first: bool,
    is_last: bool,
    controls_disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let mut row = h_flex().gap_2().items_center().child(
      div().w(px(180.0)).text_xs().child(format!(
        "{}. {} track offset (dB):",
        track_idx, &*track_config.name,
      )),
    );

    if let Some(track_input) = track_input {
      row = row.child(
        div()
          .id(SharedString::from(format!("track_input_{id}_{track_idx}")))
          .w(px(50.0))
          .child(Input::new(track_input).disabled(controls_disabled))
          .on_mouse_down_out(blur_on_click_outside(track_input.clone())),
      );
    }

    row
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
        Button::new(SharedString::from(format!("track_down_{id}_{track_idx}")))
          .icon(IconName::ArrowDown)
          .compact()
          .tooltip("Move Track Down")
          .disabled(controls_disabled || is_last)
          .on_click(cx.listener(move |this, _, window, cx| {
            this.swap_tracks(id, track_idx, track_idx + 1, window, cx);
          })),
      )
      .into_any_element()
  }

  #[inline(never)]
  fn render_track_list(
    &self,
    id: usize,
    tracks: &[TrackConfig],
    controls_disabled: bool,
    inputs: &[Entity<InputState>],
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let track_count = tracks.len();
    let mut rows = Vec::with_capacity(track_count);
    for (track_idx, track_config) in tracks.iter().enumerate() {
      rows.push(self.render_track_row(
        id,
        track_idx,
        track_config,
        inputs.get(track_idx),
        track_idx == 0,
        track_idx + 1 == track_count,
        controls_disabled,
        cx,
      ));
    }

    v_flex().gap_1().children(rows).into_any_element()
  }

  #[inline(never)]
  fn render_single_track_checkbox(
    &self,
    id: usize,
    single_track: bool,
    controls_disabled: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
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
      }))
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_item_settings(
    &self,
    item: &QueueItem,
    is_running: bool,
    cx: &mut Context<Self>,
  ) -> Option<AnyElement> {
    let id = item.id;
    let inputs = self.expanded_inputs(id)?;
    let single_track = item.settings.single_track;
    let controls_disabled = is_running || !item.status.is_pending();

    let preset_row =
      self.render_preset_row(id, &item.settings, controls_disabled, cx);
    let single_track_cb = self.render_single_track_checkbox(
      id,
      single_track,
      controls_disabled,
      cx,
    );
    let tracks_container = (!single_track).then(|| {
      self.render_track_list(
        id,
        &item.settings.tracks,
        controls_disabled,
        inputs,
        cx,
      )
    });

    Some(
      v_flex()
        .mt_2()
        .gap_2()
        .p_2()
        .rounded_sm()
        .bg(cx.theme().accent.opacity(0.02))
        .child(preset_row)
        .child(div().h(px(1.0)).w_full().bg(cx.theme().border))
        .child(single_track_cb)
        .when_some(tracks_container, |this, tracks| this.child(tracks))
        .into_any_element(),
    )
  }

  #[inline(never)]
  fn render_queue_item_status(
    &self,
    status: &QueueItemStatus,
    cx: &Context<Self>,
  ) -> AnyElement {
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
    div()
      .text_color(color)
      .text_xs()
      .child(text)
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_item_header_actions(
    &self,
    item: &QueueItem,
    is_expanded: bool,
    is_first: bool,
    is_last: bool,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let id = item.id;
    let is_pending = item.status.is_pending();
    let status = self.render_queue_item_status(&item.status, cx);

    h_flex()
      .gap_2()
      .items_center()
      .child(status)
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
      .into_any_element()
  }

  #[inline(never)]
  fn render_queue_item_progress(
    &self,
    item: &QueueItem,
    cx: &Context<Self>,
  ) -> Option<AnyElement> {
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
        )
        .into_any_element(),
    )
  }
}
