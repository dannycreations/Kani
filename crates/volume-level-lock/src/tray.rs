#![cfg(windows)]

use anyhow::Result;
use tray_icon::{
  menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
  Icon, TrayIcon, TrayIconBuilder,
};

use crate::config::Config;

pub enum TrayAction {
  ToggleInput,
  ToggleOutput,
  EditSettings,
  ToggleAutorun,
  Exit,
}

pub struct TrayApp {
  tray_icon: TrayIcon,
  menu_item_toggle_input: MenuItem,
  menu_item_toggle_output: MenuItem,
  menu_item_edit_settings: MenuItem,
  menu_item_autorun: MenuItem,
  menu_item_exit: MenuItem,
}

const WIDTH: u32 = 16;
const HEIGHT: u32 = 16;
const BUFFER_LEN: usize = (WIDTH * HEIGHT * 4) as usize;
const ICON_RADIUS: i32 = 6;

const fn generate_circle_icon(r: u8, g: u8, b: u8) -> [u8; BUFFER_LEN] {
  let mut rgba = [0u8; BUFFER_LEN];
  let mut y = 0;
  while y < HEIGHT {
    let mut x = 0;
    while x < WIDTH {
      // Pixels outside the circle stay at the zero-initialized
      // transparent value, so only the disc needs writing.
      let idx = ((y * WIDTH + x) * 4) as usize;
      let dx = x as i32 - WIDTH as i32 / 2;
      let dy = y as i32 - HEIGHT as i32 / 2;
      if dx * dx + dy * dy < ICON_RADIUS * ICON_RADIUS {
        rgba[idx] = r;
        rgba[idx + 1] = g;
        rgba[idx + 2] = b;
        rgba[idx + 3] = 255;
      }
      x += 1;
    }
    y += 1;
  }
  rgba
}

const RED_ICON_RGBA: [u8; BUFFER_LEN] = generate_circle_icon(220, 20, 60);
const ORANGE_ICON_RGBA: [u8; BUFFER_LEN] = generate_circle_icon(255, 165, 0);
const GRAY_ICON_RGBA: [u8; BUFFER_LEN] = generate_circle_icon(128, 128, 128);

const fn status_str(is_paused: bool) -> &'static str {
  if is_paused {
    "Paused"
  } else {
    "Active"
  }
}

const fn input_toggle_text(is_paused: bool) -> &'static str {
  if is_paused {
    "Resume input lock"
  } else {
    "Pause input lock"
  }
}

const fn output_toggle_text(is_paused: bool) -> &'static str {
  if is_paused {
    "Resume output lock"
  } else {
    "Pause output lock"
  }
}

const fn autorun_text_label(registered: bool) -> &'static str {
  if registered {
    "Remove autorun"
  } else {
    "Install autorun"
  }
}

fn format_tooltip(config: &Config) -> String {
  format!(
    "Input: {}% ({})\nOutput: {}% ({})",
    config.input_target,
    status_str(config.input_paused),
    config.output_target,
    status_str(config.output_paused),
  )
}

fn build_icon(input_paused: bool, output_paused: bool) -> Icon {
  let rgba = match (input_paused, output_paused) {
    (true, true) => &GRAY_ICON_RGBA,
    (false, false) => &RED_ICON_RGBA,
    _ => &ORANGE_ICON_RGBA,
  };
  Icon::from_rgba(rgba.to_vec(), WIDTH, HEIGHT)
    .expect("built-in icon RGBA buffer is always valid")
}

impl TrayApp {
  pub fn new(config: &Config, autorun_registered: bool) -> Result<Self> {
    let tray_menu = Menu::new();

    let menu_item_toggle_input =
      MenuItem::new(input_toggle_text(config.input_paused), true, None);
    let menu_item_toggle_output =
      MenuItem::new(output_toggle_text(config.output_paused), true, None);
    let menu_item_edit_settings = MenuItem::new("Edit settings", true, None);
    let menu_item_autorun =
      MenuItem::new(autorun_text_label(autorun_registered), true, None);
    let menu_item_exit = MenuItem::new("Exit", true, None);

    let sep1 = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    tray_menu.append_items(&[
      &menu_item_toggle_input,
      &menu_item_toggle_output,
      &menu_item_edit_settings,
      &sep1,
      &menu_item_autorun,
      &sep2,
      &menu_item_exit,
    ])?;

    let tray_icon = TrayIconBuilder::new()
      .with_menu(Box::new(tray_menu))
      .with_tooltip(format_tooltip(config))
      .with_icon(build_icon(config.input_paused, config.output_paused))
      .build()?;

    Ok(Self {
      tray_icon,
      menu_item_toggle_input,
      menu_item_toggle_output,
      menu_item_edit_settings,
      menu_item_autorun,
      menu_item_exit,
    })
  }

  pub fn refresh(&self, prev: &Config, next: &Config) {
    if next.input_paused != prev.input_paused {
      self
        .menu_item_toggle_input
        .set_text(input_toggle_text(next.input_paused));
    }
    if next.output_paused != prev.output_paused {
      self
        .menu_item_toggle_output
        .set_text(output_toggle_text(next.output_paused));
    }
    if (next.input_paused, next.output_paused)
      != (prev.input_paused, prev.output_paused)
    {
      let _ = self
        .tray_icon
        .set_icon(Some(build_icon(next.input_paused, next.output_paused)));
    }
    if next != prev {
      let _ = self.tray_icon.set_tooltip(Some(format_tooltip(next)));
    }
  }

  pub fn set_autorun(&self, registered: bool) {
    self
      .menu_item_autorun
      .set_text(autorun_text_label(registered));
  }

  pub fn handle_events(&self) -> Option<TrayAction> {
    let id = MenuEvent::receiver().try_recv().ok()?.id;

    if id == self.menu_item_toggle_input.id() {
      Some(TrayAction::ToggleInput)
    } else if id == self.menu_item_toggle_output.id() {
      Some(TrayAction::ToggleOutput)
    } else if id == self.menu_item_edit_settings.id() {
      Some(TrayAction::EditSettings)
    } else if id == self.menu_item_autorun.id() {
      Some(TrayAction::ToggleAutorun)
    } else if id == self.menu_item_exit.id() {
      Some(TrayAction::Exit)
    } else {
      None
    }
  }
}
