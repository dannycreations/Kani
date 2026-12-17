use std::{
  fs,
  io::IsTerminal,
  path::Path,
  sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
  },
  thread,
  time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

use crate::{
  core::{
    cli::Cli,
    queue::{is_same_path, AppState, ClaimedJob, JobFinish, QueueItemStatus},
  },
  ffmpeg::{
    progress::StepType, AudioSettings, JobProgress, Preset, RenderSettings,
  },
};

enum OutputSink {
  Interactive {
    multi: MultiProgress,
    overall: Option<ProgressBar>,
    verbose: bool,
  },
  Plain {
    print_lock: Mutex<()>,
    verbose: bool,
    quiet: bool,
  },
}

impl OutputSink {
  fn new(total_items: usize, verbose: bool, quiet: bool) -> Self {
    if !quiet && std::io::stderr().is_terminal() {
      let multi = MultiProgress::new();
      let overall = (total_items > 1).then(|| {
        let pb = multi.add(ProgressBar::new(total_items as u64));
        pb.set_style(overall_bar_style());
        pb.set_prefix("Total");
        pb.tick();
        pb
      });
      Self::Interactive {
        multi,
        overall,
        verbose,
      }
    } else {
      Self::Plain {
        print_lock: Mutex::new(()),
        verbose,
        quiet,
      }
    }
  }

  fn is_verbose(&self) -> bool {
    match self {
      Self::Interactive { verbose, .. } => *verbose,
      Self::Plain { verbose, quiet, .. } => *verbose && !*quiet,
    }
  }

  fn is_quiet(&self) -> bool {
    match self {
      Self::Interactive { .. } => false,
      Self::Plain { quiet, .. } => *quiet,
    }
  }

  fn with_stderr(&self, f: impl FnOnce()) {
    match self {
      Self::Interactive { multi, .. } => multi.suspend(f),
      Self::Plain { print_lock, .. } => {
        let _guard = print_lock.lock().unwrap();
        f();
      }
    }
  }

  fn create_job_bar(
    &self,
    index: usize,
    total: usize,
    short_name: &str,
  ) -> Option<ProgressBar> {
    let Self::Interactive { multi, overall, .. } = self else {
      return None;
    };
    let pb = match overall {
      Some(ov) => multi.insert_before(ov, ProgressBar::new(1000)),
      None => multi.add(ProgressBar::new(1000)),
    };
    pb.set_style(job_bar_style());
    pb.set_prefix(format!("[{}/{}] {short_name}", index + 1, total));
    pb.set_message("Starting...");
    Some(pb)
  }

  fn advance_overall(&self) {
    if let Self::Interactive {
      overall: Some(ov), ..
    } = self
    {
      ov.inc(1);
    }
  }

  fn finish(&self) {
    if let Self::Interactive {
      overall: Some(ov), ..
    } = self
    {
      ov.finish_and_clear();
    }
  }
}

pub(super) fn job_bar_style() -> ProgressStyle {
  ProgressStyle::with_template(
    "{prefix:.cyan.bold} [{bar:28.cyan/blue}] {percent:>3}% | {msg}",
  )
  .expect("valid job progress template")
  .progress_chars("=> ")
}

pub(super) fn overall_bar_style() -> ProgressStyle {
  ProgressStyle::with_template(
    "{prefix:.bold} [{bar:30.green/white}] {pos}/{len} ({elapsed_precise})",
  )
  .expect("valid overall progress template")
  .progress_chars("=> ")
}

fn display_filename(path: &str) -> &str {
  Path::new(path)
    .file_name()
    .and_then(|f| f.to_str())
    .unwrap_or(path)
}

fn format_duration(duration: Duration) -> String {
  let secs = duration.as_secs_f64();
  if secs < 60.0 {
    return format!("{secs:.1}s");
  }
  let total_secs = duration.as_secs();
  let mins = total_secs / 60;
  let rem_secs = total_secs % 60;
  if mins < 60 {
    return format!("{mins}m {rem_secs:02}s");
  }
  let hours = mins / 60;
  let rem_mins = mins % 60;
  format!("{hours}h {rem_mins:02}m {rem_secs:02}s")
}

fn format_step_msg(
  step: StepType,
  speed: Option<&str>,
  time_str: Option<&str>,
) -> String {
  let speed = speed.filter(|s| !s.is_empty());
  let time_str = time_str.filter(|s| !s.is_empty());
  match (time_str, speed) {
    (Some(t), Some(s)) => format!("{} ({t}, {s})", step.name()),
    (Some(t), None) => format!("{} ({t})", step.name()),
    (None, Some(s)) => format!("{} ({s})", step.name()),
    (None, None) => step.name().to_string(),
  }
}

fn print_failure(
  item_index: usize,
  total_items: usize,
  input_path: &str,
  err: &str,
  logs: &[Arc<str>],
) {
  eprintln!(
    "Failed [{}/{}]: {}",
    item_index + 1,
    total_items,
    display_filename(input_path)
  );
  eprintln!("  Error: {err}");
  if !logs.is_empty() {
    eprintln!("  Logs:");
    for line in logs {
      eprintln!("    {line}");
    }
  }
}

fn list_presets(quiet: bool) {
  if quiet {
    return;
  }
  println!("Built-in Presets:");
  for (idx, preset) in Preset::builtins().iter().enumerate() {
    println!("  [{idx}] {}", preset.name);
    println!("      Tracks (anchor priority order):");
    for track in preset.tracks {
      println!(
        "        - {:<10} stream 0:a:{:<2}   offset {:+.1} dB",
        track.name, track.index, track.default_offset
      );
    }
  }
}

fn print_dry_run(cli: &Cli, state: &AppState, audio: &AudioSettings) {
  if cli.quiet {
    return;
  }
  println!("Dry Run Plan:");
  println!("  ffmpeg : {}", cli.ffmpeg);
  println!(
    "  jobs   : {} ({})",
    cli.jobs,
    if cli.jobs > 1 {
      "parallel"
    } else {
      "sequential"
    }
  );
  if audio.single_track {
    println!("  audio  : Single-track (2-pass EBU R128 loudnorm)");
  } else {
    println!(
      "  audio  : Multi-track mix + master limiter (anchor priority order):"
    );
    for (idx, track) in audio.tracks.iter().enumerate() {
      println!(
        "    {}. {:<10} stream 0:a:{:<2}   offset {:+.1} dB",
        idx + 1,
        &*track.name,
        track.index,
        track.offset
      );
    }
  }
  println!("  queue  : {} item(s)", state.queue.len());
  for (idx, item) in state.queue.iter().enumerate() {
    println!(
      "    [{}/{}] {} -> {}",
      idx + 1,
      state.queue.len(),
      item.input_path,
      item.output_path
    );
  }
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
  if let Some(parent) = path.parent() {
    if !parent.as_os_str().is_empty() && !parent.exists() {
      fs::create_dir_all(parent).with_context(|| {
        format!("failed to create directory '{}'", parent.display())
      })?;
    }
  }
  Ok(())
}

fn prepare_queue(cli: &Cli, state: &mut AppState) -> Result<()> {
  if cli.output.is_some() && cli.inputs.len() > 1 {
    bail!(
      "--output can only be used with a single input file (use --output-dir for multiple files)"
    );
  }

  for input in &cli.inputs {
    if !input.exists() {
      bail!("input file not found: {}", input.display());
    }
    if !input.is_file() {
      bail!("input path is not a file: {}", input.display());
    }
  }

  if let Some(out_dir) = &cli.output_dir {
    if out_dir.exists() && !out_dir.is_dir() {
      bail!(
        "output directory path is not a directory: {}",
        out_dir.display()
      );
    }
    if !cli.dry_run {
      fs::create_dir_all(out_dir).with_context(|| {
        format!("failed to create output directory '{}'", out_dir.display())
      })?;
    }
  }

  state.parallel_jobs = cli.jobs;

  if let Some(explicit_out) = &cli.output {
    let input = &cli.inputs[0];
    if is_same_path(input, explicit_out) {
      bail!(
        "output path cannot be the same as input path: {}",
        explicit_out.display()
      );
    }
    if !cli.overwrite && explicit_out.exists() {
      bail!(
        "output file already exists: {} (use --overwrite to replace)",
        explicit_out.display()
      );
    }
    if !cli.dry_run {
      ensure_parent_dir(explicit_out)?;
    }
    state.add_job(
      input.to_string_lossy().into_owned(),
      explicit_out.to_string_lossy().into_owned(),
    );
  } else {
    for input in &cli.inputs {
      let input_str = input.to_string_lossy().into_owned();
      let output_str = state.compute_output_path(
        &input_str,
        cli.output_dir.as_deref(),
        cli.overwrite,
      );
      state.add_job(input_str, output_str);
    }
  }

  Ok(())
}

fn run_job(
  state: &Mutex<AppState>,
  settings: &RenderSettings,
  job: ClaimedJob,
  fail_fast: bool,
  sink: &OutputSink,
) {
  let short_name = display_filename(&job.input_path);
  let verbose = sink.is_verbose();
  let quiet = sink.is_quiet();
  let logs = Mutex::new(Vec::new());
  let mut pb = None;

  let result = if job.process.is_cancelled() {
    None
  } else {
    pb = sink.create_job_bar(job.index, job.total, short_name);
    if pb.is_none() && !quiet {
      sink.with_stderr(|| {
        eprintln!(
          "[{}/{}] Starting: {} -> {}",
          job.index + 1,
          job.total,
          short_name,
          job.output_path
        );
      });
    }

    Some(job.process.execute(
      &job.input_path,
      &job.output_path,
      settings,
      &|progress| match progress {
        JobProgress::Starting(step) => {
          if let Some(pb) = &pb {
            pb.set_position(0);
            pb.set_message(step.name().to_string());
          } else if !quiet {
            sink.with_stderr(|| {
              eprintln!("[{short_name}] Step: {}", step.name());
            });
          }
        }
        JobProgress::Progress {
          step,
          percent,
          speed,
          time_str,
        } => {
          if let Some(pb) = &pb {
            pb.set_position((percent.clamp(0.0, 1.0) * 1000.0).round() as u64);
            pb.set_message(format_step_msg(
              step,
              speed.as_deref(),
              time_str.as_deref(),
            ));
          }
        }
        JobProgress::Log(line) => {
          if verbose {
            sink.with_stderr(|| {
              if job.total > 1 {
                eprintln!("[{short_name}] {line}");
              } else {
                eprintln!("{line}");
              }
            });
          } else {
            logs.lock().unwrap().push(line);
          }
        }
      },
    ))
  };

  if let Some(pb) = pb {
    pb.finish_and_clear();
  }
  sink.advance_overall();

  let (succeeded, err_msg) = match result {
    Some(Ok(())) => (true, None),
    Some(Err(err)) => (false, Some(err.to_string())),
    None => (false, None),
  };

  let outcome = state.lock().unwrap().finish_job(
    job.index,
    succeeded,
    job.process.is_cancelled(),
    fail_fast,
  );

  match outcome {
    JobFinish::Completed => {
      if !quiet {
        sink.with_stderr(|| {
          eprintln!(
            "Done [{}/{}]: {} -> {}",
            job.index + 1,
            job.total,
            short_name,
            job.output_path
          );
        });
      }
    }
    JobFinish::Failed(to_cancel) => {
      for proc in to_cancel {
        proc.cancel();
      }
      let logs = logs.into_inner().unwrap();
      sink.with_stderr(|| {
        print_failure(
          job.index,
          job.total,
          &job.input_path,
          err_msg.as_deref().unwrap_or("unknown error"),
          &logs,
        );
      });
    }
    JobFinish::Cancelled => {
      if !quiet {
        sink.with_stderr(|| {
          eprintln!(
            "Cancelled [{}/{}]: {short_name}",
            job.index + 1,
            job.total,
          );
        });
      }
    }
  }
}

pub fn run(
  cli: Cli,
  state: Arc<Mutex<AppState>>,
  interrupted: Arc<AtomicBool>,
) -> u8 {
  if cli.list_presets {
    list_presets(cli.quiet);
    return 0;
  }

  let audio_settings = match cli.resolve_audio_settings() {
    Ok(s) => s,
    Err(err) => {
      eprintln!("Error: {err:#}");
      return 1;
    }
  };

  if let Some(export_path) = &cli.export_preset {
    if let Err(err) = ensure_parent_dir(export_path).and_then(|()| {
      fs::write(export_path, audio_settings.to_ini()).with_context(|| {
        format!("failed to write preset '{}'", export_path.display())
      })
    }) {
      eprintln!("Error: {err:#}");
      return 1;
    }
    if !cli.quiet {
      println!("Exported preset to {}", export_path.display());
    }
    if cli.inputs.is_empty() {
      return 0;
    }
  }

  let (total_items, worker_count) = {
    let mut guard = state.lock().unwrap();
    if let Err(err) = prepare_queue(&cli, &mut guard) {
      eprintln!("Error: {err:#}");
      return 1;
    }
    if cli.dry_run {
      print_dry_run(&cli, &guard, &audio_settings);
      return 0;
    }
    (guard.queue.len(), guard.worker_count())
  };

  let settings = RenderSettings {
    audio: audio_settings,
    ffmpeg_path: Arc::from(cli.ffmpeg.as_str()),
  };
  let sink = OutputSink::new(total_items, cli.verbose, cli.quiet);

  let started = Instant::now();
  thread::scope(|scope| {
    for _ in 0..worker_count {
      scope.spawn(|| loop {
        let Some(job) = state.lock().unwrap().claim_next_pending() else {
          break;
        };
        run_job(&state, &settings, job, cli.fail_fast, &sink);
      });
    }
  });
  sink.finish();
  let elapsed = started.elapsed();

  let (completed, failed, cancelled, pending) = {
    let guard = state.lock().unwrap();
    let mut completed = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;
    let mut pending = 0usize;
    for item in &guard.queue {
      match item.status {
        QueueItemStatus::Completed => completed += 1,
        QueueItemStatus::Failed => failed += 1,
        QueueItemStatus::Cancelled => cancelled += 1,
        QueueItemStatus::Pending | QueueItemStatus::Processing => pending += 1,
      }
    }
    (completed, failed, cancelled, pending)
  };

  let was_interrupted = interrupted.load(Ordering::SeqCst);
  if !cli.quiet {
    if was_interrupted {
      eprintln!("Interrupted by user.");
    }
    let mut parts = vec![format!("{completed}/{total_items} completed")];
    if failed > 0 {
      parts.push(format!("{failed} failed"));
    }
    if cancelled > 0 {
      parts.push(format!("{cancelled} cancelled"));
    }
    if pending > 0 {
      parts.push(format!("{pending} skipped"));
    }
    eprintln!(
      "Finished in {}: {}",
      format_duration(elapsed),
      parts.join(", ")
    );
  }

  if was_interrupted {
    130
  } else if failed > 0 || cancelled > 0 {
    1
  } else {
    0
  }
}
