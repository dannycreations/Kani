#![cfg_attr(not(test), windows_subsystem = "windows")]

mod config;
mod enforcer;
mod instance;
mod registry;
mod tray;

#[cfg(windows)]
use std::{
  fs,
  path::{Path, PathBuf},
  process::Command,
  sync::mpsc::{channel, Sender},
  thread,
  time::{Duration, SystemTime},
};

use anyhow::Result;
#[cfg(windows)]
use clap::Parser;
#[cfg(windows)]
use config::Config;
#[cfg(windows)]
use enforcer::{AudioEnforcer, AudioFlow};
#[cfg(windows)]
use instance::acquire_single_instance_guard;
#[cfg(windows)]
use registry::{deregister_autorun, is_autorun_registered, register_autorun};
#[cfg(windows)]
use tray::{TrayAction, TrayApp};
#[cfg(windows)]
use windows::Win32::{
  Foundation::{LPARAM, WPARAM},
  System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
  System::Threading::GetCurrentThreadId,
  UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostThreadMessageW, MSG, WM_QUIT, WM_USER,
  },
};

#[cfg(windows)]
const CONFIG_POLL_INTERVAL: Duration = Duration::from_millis(1500);
#[cfg(windows)]
const WM_WAKEUP: u32 = WM_USER + 1;

#[cfg(windows)]
#[derive(Parser)]
#[command(
  name = "volume-level-lock",
  about = "Locks input and output volume levels"
)]
struct Args {
  /// Level to lock both input and output volume at (1-100)
  #[arg(short, long)]
  level: Option<u32>,

  /// Level to lock input volume at (1-100)
  #[arg(short = 'i', long)]
  input_level: Option<u32>,

  /// Level to lock output volume at (1-100)
  #[arg(short = 'o', long)]
  output_level: Option<u32>,

  /// Install application to autorun registry
  #[arg(long)]
  install: bool,

  /// Uninstall application from autorun registry
  #[arg(long)]
  uninstall: bool,
}

fn main() -> Result<()> {
  #[cfg(not(windows))]
  {
    println!("This application is only supported on Windows.");
    return Ok(());
  }

  #[cfg(windows)]
  run_windows(Args::parse())
}

#[cfg(windows)]
pub(crate) fn wake_main_thread(main_thread_id: u32) {
  // SAFETY: `PostThreadMessageW` only reads the thread id and posts a
  // message. The message loop owns the queue for the life of the
  // process, so the id stays valid.
  unsafe {
    let _ = PostThreadMessageW(main_thread_id, WM_WAKEUP, WPARAM(0), LPARAM(0));
  }
}

#[cfg(windows)]
struct ComApartment;

#[cfg(windows)]
impl ComApartment {
  fn init() -> Result<Self> {
    // SAFETY: called before any other COM use on this thread; `Drop`
    // balances it with `CoUninitialize` on every exit path.
    unsafe {
      CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    Ok(Self)
  }
}

#[cfg(windows)]
impl Drop for ComApartment {
  fn drop(&mut self) {
    // SAFETY: balances the successful `CoInitializeEx` in `Self::init`.
    unsafe {
      CoUninitialize();
    }
  }
}

#[cfg(windows)]
fn run_windows(args: Args) -> Result<()> {
  let has_level_args = args.level.is_some()
    || args.input_level.is_some()
    || args.output_level.is_some();

  let loaded = if has_level_args {
    let config_path = Config::get_path()?;
    let mut config = Config::load_from_path(&config_path);

    if let Some(target) = args.level {
      let clamped = target.clamp(1, 100);
      config.input_target = clamped;
      config.output_target = clamped;
    }
    if let Some(target) = args.input_level {
      config.input_target = target.clamp(1, 100);
    }
    if let Some(target) = args.output_level {
      config.output_target = target.clamp(1, 100);
    }

    config.save_to_path(&config_path)?;
    Some((config, config_path))
  } else {
    None
  };

  // Autorun changes are one-shot admin commands, so they run whether or
  // not the tray app already holds the single-instance guard.
  if args.install {
    // Start the app so a fresh install is running right away. When an
    // instance is already up, the single-instance check ends this copy
    // immediately, so the spawn is best effort.
    let _ = Command::new(register_autorun()?).spawn();
    return Ok(());
  }

  if args.uninstall {
    deregister_autorun();
    return Ok(());
  }

  // Quietly exit if another instance already holds the guard.
  let Some(_guard) = acquire_single_instance_guard()? else {
    return Ok(());
  };

  let (config, config_path) = match loaded {
    Some(pair) => pair,
    None => {
      let config_path = Config::get_path()?;
      let config = Config::load_from_path(&config_path);
      (config, config_path)
    }
  };

  run_enforcer(config, config_path)
}

#[cfg(windows)]
fn sync_enforcer(enforcer: &mut AudioEnforcer, target: u32, paused: bool) {
  if paused {
    enforcer.disable();
    enforcer.set_target(target);
  } else {
    enforcer.set_target(target);
    let _ = enforcer.enable();
  }
}

#[cfg(windows)]
fn run_enforcer(mut config: Config, config_path: PathBuf) -> Result<()> {
  let _com = ComApartment::init()?;

  // SAFETY: the calling thread owns the message queue and the tray, and
  // the id stays valid for the life of the process.
  let main_thread_id = unsafe { GetCurrentThreadId() };

  let tray_app = TrayApp::new(&config, is_autorun_registered())?;

  // Exit cleanly on CTRL-C by waking the message loop with WM_QUIT.
  // SAFETY: the message queue belongs to this thread and is drained by
  // the loop below, so the id stays valid.
  ctrlc::set_handler(move || unsafe {
    let _ = PostThreadMessageW(main_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
  })?;

  let (rebind_tx, rebind_rx) = channel();
  let (config_tx, config_rx) = channel();

  let mut input_enforcer = AudioEnforcer::new(
    AudioFlow::Input,
    config.input_target,
    rebind_tx.clone(),
    main_thread_id,
  )?;
  let mut output_enforcer = AudioEnforcer::new(
    AudioFlow::Output,
    config.output_target,
    rebind_tx,
    main_thread_id,
  )?;

  sync_enforcer(
    &mut input_enforcer,
    config.input_target,
    config.input_paused,
  );
  sync_enforcer(
    &mut output_enforcer,
    config.output_target,
    config.output_paused,
  );

  spawn_config_watcher(config_path.clone(), config_tx, main_thread_id);

  let mut msg = MSG::default();
  'main: loop {
    // 1. Apply any config changes first so rebinds see current pause state.
    if let Some(new_config) = config_rx.try_iter().last() {
      if new_config != config {
        sync_enforcer(
          &mut input_enforcer,
          new_config.input_target,
          new_config.input_paused,
        );
        sync_enforcer(
          &mut output_enforcer,
          new_config.output_target,
          new_config.output_paused,
        );
        tray_app.refresh(&config, &new_config);
        config = new_config;
      }
    }

    // 2. Rebind any default audio devices that changed.
    while let Ok((flow, role)) = rebind_rx.try_recv() {
      match flow {
        AudioFlow::Input => input_enforcer.rebind_role(role),
        AudioFlow::Output => output_enforcer.rebind_role(role),
      }
    }

    // 3. Process pending tray interaction events.
    while let Some(action) = tray_app.handle_events() {
      match action {
        TrayAction::ToggleInput | TrayAction::ToggleOutput => {
          let prev = config;
          if matches!(action, TrayAction::ToggleInput) {
            config.input_paused = !config.input_paused;
            sync_enforcer(
              &mut input_enforcer,
              config.input_target,
              config.input_paused,
            );
          } else {
            config.output_paused = !config.output_paused;
            sync_enforcer(
              &mut output_enforcer,
              config.output_target,
              config.output_paused,
            );
          }
          tray_app.refresh(&prev, &config);
          let _ = config.save_to_path(&config_path);
        }
        TrayAction::EditSettings => {
          // Seed a file for the editor only when none exists, so
          // opening settings never overwrites what is already there.
          if !config_path.exists() {
            let _ = config.save_to_path(&config_path);
          }
          let _ = Command::new("notepad.exe").arg(&config_path).spawn();
        }
        TrayAction::ToggleAutorun => {
          if is_autorun_registered() {
            deregister_autorun();
          } else {
            let _ = register_autorun();
          }
          tray_app.set_autorun(is_autorun_registered());
        }
        TrayAction::Exit => break 'main,
      }
    }

    // 4. Block until a message is received.
    // SAFETY: `msg` is a live `MSG` buffer for the whole call, and
    // `None` means the thread's own queue, which this thread drains.
    let received = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
    // 0 means WM_QUIT was retrieved, which is not written into `msg`, and
    // -1 means the call failed. Neither is a message to dispatch, and
    // looping on either would spin instead of exit.
    if received <= 0 {
      break;
    }

    // SAFETY: `received > 0` means `msg` holds a message this thread's
    // queue produced, so it is valid to dispatch.
    unsafe {
      let _ = DispatchMessageW(&msg);
    }
  }

  Ok(())
}

#[cfg(windows)]
fn file_modified(path: &Path) -> Option<SystemTime> {
  fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(windows)]
fn spawn_config_watcher(
  config_path: PathBuf,
  config_tx: Sender<Config>,
  main_thread_id: u32,
) {
  thread::spawn(move || {
    let mut last_modified = file_modified(&config_path);

    loop {
      thread::sleep(CONFIG_POLL_INTERVAL);

      let current_modified = file_modified(&config_path);
      // Nothing changed on disk, skip the reparse entirely. A file that
      // does not exist yet compares equal to a missing one, so the first
      // write after startup is still picked up.
      if current_modified == last_modified {
        continue;
      }
      last_modified = current_modified;

      let config = Config::load_from_path(&config_path);
      if config_tx.send(config).is_err() {
        break;
      }
      wake_main_thread(main_thread_id);
    }
  });
}
