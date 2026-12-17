mod core;
mod ffmpeg;

use core::{cli::Cli, queue::AppState, runner};
use std::{
  panic::{set_hook, take_hook},
  process::{exit, ExitCode},
  sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
  },
};

use clap::Parser;
use ffmpeg::kill_all_children;

fn main() -> ExitCode {
  let default_hook = take_hook();
  set_hook(Box::new(move |info| {
    kill_all_children();
    default_hook(info);
  }));

  let cli = Cli::parse();
  let state = Arc::new(Mutex::new(AppState::new()));
  let interrupted = Arc::new(AtomicBool::new(false));

  let ctrlc_state = Arc::clone(&state);
  let ctrlc_interrupted = Arc::clone(&interrupted);
  let _ = ctrlc::set_handler(move || {
    if ctrlc_interrupted.swap(true, Ordering::SeqCst) {
      kill_all_children();
      exit(130);
    }
    let cancelled = ctrlc_state
      .lock()
      .map(|mut s| s.cancel_running_jobs())
      .unwrap_or_default();
    for proc in cancelled {
      proc.cancel();
    }
    kill_all_children();
  });

  let code = runner::run(cli, state, interrupted);
  kill_all_children();
  ExitCode::from(code)
}
