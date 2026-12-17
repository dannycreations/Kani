use std::{
  borrow::Cow,
  collections::VecDeque,
  fmt::Write as _,
  io::{BufRead, BufReader},
  path::Path,
  process::{Child, Command, Stdio},
  str::from_utf8,
  sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex, OnceLock,
  },
  thread,
};

use anyhow::{anyhow, Result};

use crate::ffmpeg::{
  progress::{
    self, Ebur128MetricKind, Ebur128Parser, JobProgress, LoudnormResult,
    ProgressInfo, StepType,
  },
  settings::RenderSettings,
  track::{self, TrackStats},
  DEFAULT_CUSTOM_VFLAGS, DEFAULT_LOUDNORM_CONFIG,
};

#[cfg(test)]
#[path = "process_test.rs"]
mod process_test;

const MAX_STDERR_TAIL_LINES: usize = 100;

struct Step<'a> {
  kind: StepType,
  number: usize,
  total: usize,
  on_progress: &'a (dyn Fn(JobProgress) + Send + Sync),
}

impl Step<'_> {
  fn log(&self, line: impl Into<Arc<str>>) {
    (self.on_progress)(JobProgress::Log(line.into()));
  }
}

type SharedChild = Arc<Mutex<Option<Child>>>;

pub(crate) static ACTIVE_CHILDREN: LazyLock<Mutex<Vec<SharedChild>>> =
  LazyLock::new(|| Mutex::new(Vec::new()));

pub fn register_child(handle: SharedChild) {
  if let Ok(mut lock) = ACTIVE_CHILDREN.lock() {
    lock.push(handle);
  }
}

fn deregister_child(handle: &SharedChild) {
  if let Ok(mut lock) = ACTIVE_CHILDREN.lock() {
    lock.retain(|h| !Arc::ptr_eq(h, handle));
  }
}

fn kill_child(slot: &mut Option<Child>) {
  if let Some(mut child) = slot.take() {
    let _ = child.kill();
    let _ = child.wait();
  }
}

pub fn kill_all_children() {
  // Reached from the panic hook, so a poisoned lock must not panic again.
  if let Ok(mut lock) = ACTIVE_CHILDREN.lock() {
    for handle in lock.drain(..) {
      if let Ok(mut child_lock) = handle.lock() {
        kill_child(&mut child_lock);
      }
    }
  }
}

struct ChildRegistrationGuard(SharedChild);

impl Drop for ChildRegistrationGuard {
  fn drop(&mut self) {
    deregister_child(&self.0);
  }
}

pub struct RenderProcess {
  child_handle: Arc<Mutex<Option<Child>>>,
  cancelled: AtomicBool,
}

impl Drop for RenderProcess {
  fn drop(&mut self) {
    self.cancel();
  }
}

impl RenderProcess {
  pub fn new() -> Self {
    Self {
      child_handle: Arc::new(Mutex::new(None)),
      cancelled: AtomicBool::new(false),
    }
  }

  pub fn cancel(&self) {
    self.cancelled.store(true, Ordering::SeqCst);
    // `Drop` calls this, so a poisoned lock must not panic a second time.
    if let Ok(mut slot) = self.child_handle.lock() {
      kill_child(&mut slot);
    }
  }

  fn run_command(
    &self,
    ffmpeg_path: &str,
    args: &[String],
    step: StepType,
    on_progress: &(dyn Fn(JobProgress) + Send + Sync),
    on_line: &mut dyn FnMut(&str),
  ) -> Result<()> {
    if self.cancelled.load(Ordering::SeqCst) {
      return Err(anyhow!("Job was cancelled."));
    }

    let mut child = Command::new(ffmpeg_path)
      .args(args)
      // Ask ffmpeg for structured progress reports on stdout.
      .args(["-progress", "-"])
      .stdin(Stdio::null())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .map_err(|e| {
        anyhow!(
          "Failed to start ffmpeg: {}. Check if ffmpeg is in your PATH.",
          e
        )
      })?;

    let stdout_pipe = child
      .stdout
      .take()
      .ok_or_else(|| anyhow!("Failed to open stdout pipe."))?;
    let stderr_pipe = child
      .stderr
      .take()
      .ok_or_else(|| anyhow!("Failed to open stderr pipe."))?;

    {
      let mut lock = self.child_handle.lock().unwrap();
      if self.cancelled.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(anyhow!("Job was cancelled."));
      }
      *lock = Some(child);
    }

    register_child(Arc::clone(&self.child_handle));
    let _guard = ChildRegistrationGuard(Arc::clone(&self.child_handle));

    // ffmpeg reports the media duration once on stderr; the stdout reader needs
    // it to turn timestamps into a percentage.
    let duration = OnceLock::<f32>::new();
    let mut stderr_tail = VecDeque::with_capacity(MAX_STDERR_TAIL_LINES);
    thread::scope(|s| {
      s.spawn(|| {
        let reader = BufReader::new(stdout_pipe);
        let mut progress_info = ProgressInfo::default();

        for line in reader.lines() {
          let Ok(line) = line else {
            break; // process killed or closed pipe
          };

          if !progress_info.parse_line(&line) {
            continue;
          }

          let percent = match duration.get().copied() {
            Some(total) if total > 0.0 => {
              let elapsed =
                progress_info.out_time_us.unwrap_or(0) as f32 / 1_000_000.0;
              (elapsed / total).clamp(0.0, 1.0)
            }
            _ => 0.0,
          };

          on_progress(JobProgress::Progress {
            step,
            percent,
            speed: progress_info.speed.clone(),
            time_str: progress_info.out_time.clone(),
          });
        }
      });

      let mut reader = BufReader::new(stderr_pipe);
      let mut buf = Vec::new();

      loop {
        buf.clear();
        // Read lines terminated by '\n' or '\r' (used by ebur128/loudnorm and progress output).
        let bytes_read = match reader.read_until(b'\n', &mut buf) {
          Ok(0) => break,
          Ok(n) => n,
          Err(_) => break,
        };

        let chunk = match from_utf8(&buf[..bytes_read]) {
          Ok(s) => Cow::Borrowed(s),
          Err(_) => String::from_utf8_lossy(&buf[..bytes_read]),
        };
        for line in chunk.split('\r') {
          let trimmed = line.trim_end_matches('\n');
          if trimmed.is_empty() {
            continue;
          }

          on_line(trimmed);

          if duration.get().is_none() {
            if let Some(d) = progress::parse_duration(trimmed) {
              let _ = duration.set(d);
            }
          }

          let is_stats = (trimmed.starts_with("frame=")
            || trimmed.starts_with("size="))
            && trimmed.contains("time=");
          if !is_stats {
            if stderr_tail.len() == MAX_STDERR_TAIL_LINES {
              stderr_tail.pop_front();
            }
            stderr_tail.push_back(trimmed.to_string());
          }
        }
      }
    });

    let child = self.child_handle.lock().unwrap().take();
    let Some(mut child) = child else {
      return Err(anyhow!("Job was cancelled."));
    };
    let status = child.wait()?;

    if self.cancelled.load(Ordering::SeqCst) {
      return Err(anyhow!("Job was cancelled."));
    }

    if !status.success() {
      on_progress(JobProgress::Log(Arc::from(format!(
        "Command: {} {} -progress -",
        ffmpeg_path,
        args.join(" ")
      ))));
      for line in &stderr_tail {
        on_progress(JobProgress::Log(Arc::from(line.as_str())));
      }
      let detail = stderr_tail
        .iter()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(String::as_str);
      return match detail {
        Some(last_line) => Err(anyhow!(
          "ffmpeg exited with error code: {:?} ({})",
          status.code(),
          last_line
        )),
        None => Err(anyhow!(
          "ffmpeg exited with error code: {:?}",
          status.code()
        )),
      };
    }

    Ok(())
  }

  fn run_step(
    &self,
    ffmpeg_path: &str,
    args: &[String],
    step: &Step,
    on_line: &mut dyn FnMut(&str),
  ) -> Result<()> {
    (step.on_progress)(JobProgress::Starting(step.kind));
    step.log(format!(
      "Starting Step [{}/{}]: {}...",
      step.number,
      step.total,
      step.kind.name()
    ));

    self
      .run_command(ffmpeg_path, args, step.kind, step.on_progress, on_line)
      .map_err(|e| anyhow!("Step {} Failed: {}", step.number, e))
  }

  fn run_mix_computation(
    &self,
    input_file: &str,
    settings: &RenderSettings,
    step: &Step,
  ) -> Result<(Vec<f32>, Vec<TrackStats>)> {
    let audio_tracks = &settings.audio.tracks;
    let track_count = audio_tracks.len();

    let filter = audio_tracks
      .iter()
      .enumerate()
      .map(|(i, t)| {
        format!("[0:a:{}]ebur128=peak=true:framelog=quiet[a{}]", t.index, i)
      })
      .collect::<Vec<_>>()
      .join(";");

    let mut mix_args = vec![
      "-i".to_string(),
      input_file.to_string(),
      "-filter_complex".to_string(),
      filter,
    ];
    for i in 0..track_count {
      mix_args.push("-map".to_string());
      mix_args.push(format!("[a{}]", i));
    }
    mix_args.push("-f".to_string());
    mix_args.push("null".to_string());
    mix_args.push("-".to_string());

    let mut track_stats = vec![TrackStats::default(); track_count];
    let mut parser = Ebur128Parser::default();
    self.run_step(&settings.ffmpeg_path, &mix_args, step, &mut |line| {
      let Some(metric) = parser.parse_line(line) else {
        return;
      };
      let Some(stats) = track_stats.get_mut(metric.track_index) else {
        return;
      };
      match metric.kind {
        Ebur128MetricKind::IntegratedLufs => {
          stats.integrated_lufs = Some(metric.value);
        }
        Ebur128MetricKind::TruePeakDb => {
          stats.true_peak_db = Some(metric.value);
        }
      }
    })?;

    let show_val = |value: Option<f32>, unit: &str| match value {
      Some(v) if v.is_finite() => format!("{:.1} {}", v, unit),
      Some(_) => format!("-inf {}", unit),
      None => "-".to_owned(),
    };
    for (i, stats) in track_stats.iter().enumerate() {
      step.log(format!(
        "  {}  loudness: {}   true peak: {}",
        audio_tracks[i].name,
        show_val(stats.integrated_lufs, "LUFS"),
        show_val(stats.true_peak_db, "dBTP"),
      ));
    }

    let volumes = if let Some(computed) =
      track::compute_mix_volumes(&settings.audio, &track_stats)
    {
      step.log("Computed volume adjustments:");
      for ((vol, stats), track) in
        computed.iter().zip(&track_stats).zip(audio_tracks)
      {
        let Some(lufs) = stats.integrated_lufs else {
          continue;
        };
        let peak_note = match stats.true_peak_db {
          Some(tp) if tp.is_finite() => {
            format!("   (peak {:.1} dBTP)", tp + vol)
          }
          _ => String::new(),
        };
        step.log(format!(
          "  {:<9} {:+.1} dB  ->  {:.1} LUFS{}",
          &*track.name,
          vol,
          lufs + vol,
          peak_note,
        ));
      }
      computed
    } else {
      step.log(
        "Warning: track levels unreadable; falling back to 0dB adjustments",
      );
      vec![0.0; track_count]
    };

    Ok((volumes, track_stats))
  }

  fn run_audio_analysis(
    &self,
    input_file: &str,
    settings: &RenderSettings,
    volumes: Option<&[f32]>,
    step: &Step,
  ) -> Result<LoudnormResult> {
    let mut analysis_args = vec!["-i".to_string(), input_file.to_string()];
    track::append_filter_args(
      &mut analysis_args,
      &settings.audio.tracks,
      volumes,
      &format!("{DEFAULT_LOUDNORM_CONFIG}:print_format=json"),
    );
    analysis_args.push("-f".to_string());
    analysis_args.push("null".to_string());
    analysis_args.push("-".to_string());

    let mut input_i = None;
    let mut input_lra = None;
    let mut input_tp = None;
    let mut input_thresh = None;
    let mut target_offset = None;

    self.run_step(
      &settings.ffmpeg_path,
      &analysis_args,
      step,
      &mut |line| {
        let slots = [
          ("\"input_i\"", &mut input_i),
          ("\"input_lra\"", &mut input_lra),
          ("\"input_tp\"", &mut input_tp),
          ("\"input_thresh\"", &mut input_thresh),
          ("\"target_offset\"", &mut target_offset),
        ];
        for (key, slot) in slots {
          if slot.is_none() {
            *slot = progress::extract_loudnorm_val(line, key);
          }
        }
      },
    )?;

    let require = |value: Option<f32>| -> Result<f32> {
      value.ok_or_else(|| {
        anyhow!("Failed to parse loudnorm JSON output from ffmpeg.")
      })
    };

    let res = LoudnormResult {
      input_i: require(input_i)?,
      input_lra: require(input_lra)?,
      input_tp: require(input_tp)?,
      input_thresh: require(input_thresh)?,
      target_offset: require(target_offset)?,
    };

    for (label, value, unit) in [
      ("Integrated Loudness (I)", res.input_i, "LUFS"),
      ("Loudness Range  (LRA)", res.input_lra, "LU"),
      ("True Peak       (TP)", res.input_tp, "dB"),
      ("Threshold", res.input_thresh, ""),
      ("Offset", res.target_offset, ""),
    ] {
      let mut entry = format!("  {label:<24}: {value}");
      if !unit.is_empty() {
        let _ = write!(entry, " {unit}");
      }
      step.log(entry);
    }

    Ok(res)
  }

  fn run_video_encoding(
    &self,
    input_file: &str,
    output_file: &str,
    settings: &RenderSettings,
    res: &LoudnormResult,
    mix: Option<&(Vec<f32>, Vec<TrackStats>)>,
    step: &Step,
  ) -> Result<()> {
    let volumes = mix.map(|(vols, _)| vols.as_slice());
    let (audio_filter, master_gain) = match mix {
      Some((vols, stats)) => {
        let gain = track::compute_master_gain(
          &settings.audio,
          stats,
          vols,
          res.input_i,
        );
        (track::master_filter(gain), Some(gain))
      }
      None => (
        format!(
          "{DEFAULT_LOUDNORM_CONFIG}:measured_I={}:measured_LRA={}:measured_TP={}:measured_thresh={}:offset={}:linear=true",
          res.input_i, res.input_lra, res.input_tp, res.input_thresh, res.target_offset
        ),
        None,
      ),
    };

    let mut encode_args =
      vec!["-y".to_string(), "-i".to_string(), input_file.to_string()];
    track::append_filter_args(
      &mut encode_args,
      &settings.audio.tracks,
      volumes,
      &audio_filter,
    );

    encode_args
      .extend(DEFAULT_CUSTOM_VFLAGS.iter().map(|flag| flag.to_string()));
    encode_args.push(output_file.to_string());

    self.run_step(&settings.ffmpeg_path, &encode_args, step, &mut |_| {})?;
    if let Some(gain) = master_gain {
      step.log(format!(
        "  Master gain: {:+.1} dB (peak limit -1.5 dBFS)",
        gain
      ));
    }
    step.log(format!("Output at {}", output_file));

    Ok(())
  }

  pub fn execute(
    &self,
    input_file: &str,
    output_file: &str,
    settings: &RenderSettings,
    on_progress: &(dyn Fn(JobProgress) + Send + Sync),
  ) -> Result<()> {
    let res =
      self.execute_inner(input_file, output_file, settings, on_progress);
    if let Err(ref err) = res {
      on_progress(JobProgress::Failed(Arc::from(err.to_string())));
    }
    res
  }

  fn execute_inner(
    &self,
    input_file: &str,
    output_file: &str,
    settings: &RenderSettings,
    on_progress: &(dyn Fn(JobProgress) + Send + Sync),
  ) -> Result<()> {
    if !Path::new(input_file).exists() {
      return Err(anyhow!("Input file not found: {}", input_file));
    }

    let single_track = settings.audio.single_track;
    let total = if single_track { 2 } else { 3 };
    let mut number = 1;

    let mix_result = if single_track {
      None
    } else {
      let step = Step {
        kind: StepType::MixComputation,
        number,
        total,
        on_progress,
      };
      number += 1;
      Some(self.run_mix_computation(input_file, settings, &step)?)
    };

    let analysis_step = Step {
      kind: StepType::AudioAnalysis,
      number,
      total,
      on_progress,
    };
    let loudnorm_res = self.run_audio_analysis(
      input_file,
      settings,
      mix_result.as_ref().map(|(vols, _)| vols.as_slice()),
      &analysis_step,
    )?;

    let encode_step = Step {
      kind: StepType::VideoEncoding,
      number: number + 1,
      total,
      on_progress,
    };
    self.run_video_encoding(
      input_file,
      output_file,
      settings,
      &loudnorm_res,
      mix_result.as_ref(),
      &encode_step,
    )?;

    on_progress(JobProgress::Completed);
    Ok(())
  }
}
