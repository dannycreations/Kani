use std::{
  mem,
  path::{Path, PathBuf},
  sync::{Arc, Mutex},
  thread,
};

use crate::ffmpeg::{
  AudioSettings, JobProgress, Preset, RenderProcess, RenderSettings,
};

#[cfg(test)]
#[path = "queue_test.rs"]
mod queue_test;

#[derive(Debug, Clone, PartialEq)]
pub enum QueueItemStatus {
  Pending,
  Processing {
    step: &'static str,
    percent: f32,
    speed: Option<Arc<str>>,
    time_str: Option<Arc<str>>,
  },
  Completed,
  Failed(Arc<str>),
  Cancelled,
}

impl QueueItemStatus {
  pub fn is_pending(&self) -> bool {
    matches!(self, Self::Pending)
  }

  pub fn is_finished(&self) -> bool {
    matches!(self, Self::Completed | Self::Failed(_) | Self::Cancelled)
  }
}

fn compute_output_path(input_path: &str, queue: &[QueueItem]) -> String {
  let mut candidate = PathBuf::from(input_path);
  candidate.set_extension("mp4");

  let taken = |path: &str| {
    Path::new(path).exists()
      || queue.iter().any(|item| &*item.output_path == path)
  };

  let first = candidate.to_string_lossy().into_owned();
  if !taken(&first) {
    return first;
  }

  let parent = candidate.parent().unwrap_or_else(|| Path::new(""));
  let stem = candidate
    .file_stem()
    .and_then(|s| s.to_str())
    .unwrap_or("output");
  for suffix in 1.. {
    let next = parent
      .join(format!("{stem}_{suffix}.mp4"))
      .to_string_lossy()
      .into_owned();
    if !taken(&next) {
      return next;
    }
  }
  unreachable!()
}

#[derive(Debug, Clone)]
pub struct QueueItem {
  pub id: usize,
  pub input_path: Arc<str>,
  pub output_path: Arc<str>,
  pub settings: AudioSettings,
  pub status: QueueItemStatus,
  pub logs: Vec<Arc<str>>,
}

pub struct AppState {
  pub queue: Vec<QueueItem>,
  pub ffmpeg_path: Arc<str>,
  pub enable_parallel: bool,
  pub parallel_jobs: usize,
  pub is_running: bool,
  pub active_processes: Vec<(usize, Arc<RenderProcess>)>,
  next_id: usize,
}

impl AppState {
  pub fn new() -> Self {
    Self {
      queue: Vec::new(),
      ffmpeg_path: Arc::from("ffmpeg"),
      enable_parallel: false,
      parallel_jobs: 2,
      is_running: false,
      active_processes: Vec::new(),
      next_id: 1,
    }
  }

  pub fn item(&self, id: usize) -> Option<&QueueItem> {
    self.queue.iter().find(|item| item.id == id)
  }

  pub fn item_mut(&mut self, id: usize) -> Option<&mut QueueItem> {
    self.queue.iter_mut().find(|item| item.id == id)
  }

  pub fn is_job_active(&self, id: usize) -> bool {
    self
      .active_processes
      .iter()
      .any(|(job_id, _)| *job_id == id)
  }

  pub fn has_pending(&self) -> bool {
    self.queue.iter().any(|item| item.status.is_pending())
  }

  pub fn add_file(&mut self, path: String) {
    let output_path = compute_output_path(&path, &self.queue);
    self.queue.push(QueueItem {
      id: self.next_id,
      input_path: Arc::from(path),
      output_path: Arc::from(output_path),
      settings: AudioSettings::from_preset(&Preset::builtins()[0]),
      status: QueueItemStatus::Pending,
      logs: Vec::new(),
    });
    self.next_id += 1;
  }

  pub fn remove_item(&mut self, id: usize) {
    if let Some(pos) = self.active_processes.iter().position(|(j, _)| *j == id)
    {
      let (_, proc) = self.active_processes.remove(pos);
      proc.cancel();
    }
    self.queue.retain(|item| item.id != id);
  }

  pub fn stop(&mut self) {
    self.is_running = false;
    let active = mem::take(&mut self.active_processes);
    for (job_id, proc) in active {
      proc.cancel();
      if let Some(item) = self.item_mut(job_id) {
        item.status = QueueItemStatus::Cancelled;
        item.logs.push(Arc::from("Processing stopped by user."));
      }
    }
  }

  pub fn clear_completed(&mut self) {
    self.queue.retain(|item| !item.status.is_finished());
  }

  pub fn clear_all(&mut self) {
    self.stop();
    self.queue.clear();
    self.next_id = 1;
  }

  pub fn move_item(&mut self, id: usize, offset: isize) {
    let Some(from) = self.queue.iter().position(|item| item.id == id) else {
      return;
    };
    let to = from as isize + offset;
    if to < 0 || to as usize >= self.queue.len() {
      return;
    }
    let to = to as usize;

    if self.queue[from].status.is_pending()
      && self.queue[to].status.is_pending()
    {
      self.queue.swap(from, to);
    }
  }

  pub fn start(state: &Arc<Mutex<AppState>>) {
    {
      let mut state = state.lock().unwrap();
      if state.is_running || !state.has_pending() {
        return;
      }
      state.is_running = true;
    }

    Self::pump_queue(state);
  }

  fn pump_queue(state: &Arc<Mutex<AppState>>) {
    loop {
      let job = {
        let mut state = state.lock().unwrap();
        if !state.is_running {
          return;
        }
        let max_jobs = if state.enable_parallel {
          state.parallel_jobs.max(1)
        } else {
          1
        };
        if state.active_processes.len() >= max_jobs {
          return;
        }
        match state.claim_next_pending() {
          Some(job) => job,
          None => return,
        }
      };

      // The state lock is released before spawning so the new worker can report
      // progress right away.
      let job_state = Arc::clone(state);
      thread::spawn(move || Self::run_job(job_state, job));
    }
  }

  fn claim_next_pending(&mut self) -> Option<Job> {
    let pos = self
      .queue
      .iter()
      .position(|item| item.status.is_pending())?;
    let item = &mut self.queue[pos];

    item.status = QueueItemStatus::Processing {
      step: "Starting...",
      percent: 0.0,
      speed: None,
      time_str: None,
    };
    item.logs.clear();

    let job = Job {
      id: item.id,
      process: Arc::new(RenderProcess::new()),
      input_path: Arc::clone(&item.input_path),
      output_path: Arc::clone(&item.output_path),
      settings: RenderSettings {
        audio: item.settings.clone(),
        ffmpeg_path: Arc::clone(&self.ffmpeg_path),
      },
    };
    self
      .active_processes
      .push((job.id, Arc::clone(&job.process)));
    Some(job)
  }

  fn run_job(state: Arc<Mutex<AppState>>, job: Job) {
    let Job {
      id,
      process,
      input_path,
      output_path,
      settings,
    } = job;

    // Progress and failures are applied directly through the callback.
    let _ =
      process.execute(&input_path, &output_path, &settings, &|progress| {
        let mut state = state.lock().unwrap();
        if state.is_running && state.is_job_active(id) {
          if let Some(item) = state.item_mut(id) {
            item.apply_progress(progress);
          }
        }
      });

    {
      let mut state = state.lock().unwrap();
      state.active_processes.retain(|(job_id, _)| *job_id != id);
      if let Some(item) = state.item_mut(id) {
        if let QueueItemStatus::Processing { .. } = item.status {
          item.status = QueueItemStatus::Cancelled;
          item.logs.push(Arc::from("Job cancelled or stopped."));
        }
      }

      if !state.has_pending() && state.active_processes.is_empty() {
        state.is_running = false;
      }
    }

    Self::pump_queue(&state);
  }
}

struct Job {
  id: usize,
  process: Arc<RenderProcess>,
  input_path: Arc<str>,
  output_path: Arc<str>,
  settings: RenderSettings,
}

impl QueueItem {
  fn apply_progress(&mut self, progress: JobProgress) {
    match progress {
      JobProgress::Starting(step) => {
        self.status = QueueItemStatus::Processing {
          step: step.name(),
          percent: 0.0,
          speed: None,
          time_str: None,
        };
      }
      JobProgress::Log(line) => self.logs.push(line),
      JobProgress::Progress {
        step,
        percent,
        speed,
        time_str,
      } => {
        self.status = QueueItemStatus::Processing {
          step: step.name(),
          percent,
          speed,
          time_str,
        };
      }
      JobProgress::Completed => self.status = QueueItemStatus::Completed,
      JobProgress::Failed(error) => {
        self.status = QueueItemStatus::Failed(error);
      }
    }
  }
}
