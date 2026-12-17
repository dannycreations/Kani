use std::{
  ffi::OsStr,
  mem,
  path::{Component, Path, PathBuf},
  sync::{Arc, Mutex},
  thread,
};

use crate::ffmpeg::{
  AudioSettings, JobProgress, RenderProcess, RenderSettings,
};

#[cfg(test)]
#[path = "queue_test.rs"]
mod queue_test;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueItemStatus {
  Pending,
  Processing,
  Completed,
  Failed(Arc<str>),
  Cancelled,
}

impl QueueItemStatus {
  pub fn is_pending(&self) -> bool {
    matches!(self, Self::Pending)
  }
}

#[derive(Debug, Clone)]
pub enum QueueEventKind {
  JobStarted,
  Progress(JobProgress),
  JobCancelled,
}

#[derive(Debug, Clone)]
pub struct JobEvent {
  pub id: usize,
  pub item_index: usize,
  pub total_items: usize,
  pub input_path: Arc<str>,
  pub output_path: Arc<str>,
  pub kind: QueueEventKind,
}

fn normalize_lexical(path: &Path) -> PathBuf {
  let mut out = PathBuf::new();
  for comp in path.components() {
    match comp {
      Component::CurDir => {}
      Component::ParentDir => {
        if !out.pop() {
          out.push(comp);
        }
      }
      _ => out.push(comp),
    }
  }
  out
}

pub fn is_same_path(a: &Path, b: &Path) -> bool {
  if normalize_lexical(a) == normalize_lexical(b) {
    return true;
  }
  if let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) {
    return ca == cb;
  }
  if let (Some(ap), Some(af), Some(bp), Some(bf)) =
    (a.parent(), a.file_name(), b.parent(), b.file_name())
  {
    let ap = if ap.as_os_str().is_empty() {
      Path::new(".")
    } else {
      ap
    };
    let bp = if bp.as_os_str().is_empty() {
      Path::new(".")
    } else {
      bp
    };
    if let (Ok(cap), Ok(cbp)) = (ap.canonicalize(), bp.canonicalize()) {
      return cap.join(af) == cbp.join(bf);
    }
  }
  false
}

fn compute_output_path_for(
  input_path: &str,
  output_dir: Option<&Path>,
  overwrite: bool,
  queue: &[QueueItem],
) -> String {
  let input = Path::new(input_path);
  let mut candidate = match output_dir {
    Some(dir) => {
      let name = input
        .file_name()
        .unwrap_or_else(|| OsStr::new("output.mp4"));
      dir.join(name)
    }
    None => input.to_path_buf(),
  };
  candidate.set_extension("mp4");

  let taken = |path: &Path| {
    let path_str = path.to_string_lossy();
    is_same_path(input, path)
      || (!overwrite && path.exists())
      || queue
        .iter()
        .any(|item| &*item.output_path == path_str.as_ref())
  };

  if !taken(&candidate) {
    return candidate.to_string_lossy().into_owned();
  }

  let parent = candidate.parent().unwrap_or_else(|| Path::new(""));
  let stem = candidate
    .file_stem()
    .and_then(|s| s.to_str())
    .unwrap_or("output");
  for suffix in 1.. {
    let next = parent.join(format!("{stem}_{suffix}.mp4"));
    if !taken(&next) {
      return next.to_string_lossy().into_owned();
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

  pub fn compute_output_path(
    &self,
    input_path: &str,
    output_dir: Option<&Path>,
    overwrite: bool,
  ) -> String {
    compute_output_path_for(input_path, output_dir, overwrite, &self.queue)
  }

  pub fn add_job(
    &mut self,
    input_path: String,
    output_path: String,
    settings: AudioSettings,
  ) -> usize {
    let id = self.next_id;
    self.queue.push(QueueItem {
      id,
      input_path: Arc::from(input_path),
      output_path: Arc::from(output_path),
      settings,
      status: QueueItemStatus::Pending,
      logs: Vec::new(),
    });
    self.next_id += 1;
    id
  }

  #[cfg(test)]
  pub fn add_file(&mut self, path: String) -> usize {
    let output_path = self.compute_output_path(&path, None, false);
    self.add_job(
      path,
      output_path,
      AudioSettings::from_preset(&crate::ffmpeg::Preset::builtins()[0]),
    )
  }

  pub fn cancel_running_jobs(&mut self) -> Vec<Arc<RenderProcess>> {
    self.is_running = false;
    let active = mem::take(&mut self.active_processes);
    let mut processes = Vec::with_capacity(active.len());
    for (job_id, proc) in active {
      if let Some(item) = self.item_mut(job_id) {
        item.status = QueueItemStatus::Cancelled;
        item.logs.push(Arc::from("Processing stopped by user."));
      }
      processes.push(proc);
    }
    processes
  }

  pub fn run(
    state: &Arc<Mutex<AppState>>,
    fail_fast: bool,
    on_event: &(dyn Fn(JobEvent) + Send + Sync),
  ) {
    let worker_count = {
      let mut guard = state.lock().unwrap();
      if guard.is_running || !guard.has_pending() {
        return;
      }
      guard.is_running = true;
      let max_jobs = if guard.enable_parallel {
        guard.parallel_jobs.max(1)
      } else {
        1
      };
      let pending_count = guard
        .queue
        .iter()
        .filter(|item| item.status.is_pending())
        .count();
      max_jobs.min(pending_count)
    };

    thread::scope(|scope| {
      for _ in 0..worker_count {
        scope.spawn(|| loop {
          let job = {
            let mut guard = state.lock().unwrap();
            if !guard.is_running {
              break;
            }
            match guard.claim_next_pending() {
              Some(job) => job,
              None => break,
            }
          };

          Self::run_job(state, job, fail_fast, on_event);
        });
      }
    });

    state.lock().unwrap().is_running = false;
  }

  fn claim_next_pending(&mut self) -> Option<Job> {
    let total_items = self.queue.len();
    let pos = self
      .queue
      .iter()
      .position(|item| item.status.is_pending())?;
    let item = &mut self.queue[pos];

    item.status = QueueItemStatus::Processing;
    item.logs.clear();

    let job = Job {
      id: item.id,
      item_index: pos,
      total_items,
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

  fn run_job(
    state: &Arc<Mutex<AppState>>,
    job: Job,
    fail_fast: bool,
    on_event: &(dyn Fn(JobEvent) + Send + Sync),
  ) {
    let Job {
      id,
      item_index,
      total_items,
      process,
      input_path,
      output_path,
      settings,
    } = job;

    let still_active = {
      let guard = state.lock().unwrap();
      guard.is_running && guard.is_job_active(id)
    };

    if still_active {
      on_event(JobEvent {
        id,
        item_index,
        total_items,
        input_path: Arc::clone(&input_path),
        output_path: Arc::clone(&output_path),
        kind: QueueEventKind::JobStarted,
      });

      let _ =
        process.execute(&input_path, &output_path, &settings, &|progress| {
          let is_failure = matches!(progress, JobProgress::Failed(_));
          let (should_emit, to_cancel) = {
            let mut guard = state.lock().unwrap();
            if guard.is_running && guard.is_job_active(id) {
              if let Some(item) = guard.item_mut(id) {
                item.apply_progress(progress.clone());
              }
              if is_failure {
                guard.active_processes.retain(|(job_id, _)| *job_id != id);
                let cancelled = if fail_fast {
                  guard.cancel_running_jobs()
                } else {
                  Vec::new()
                };
                (true, cancelled)
              } else {
                (true, Vec::new())
              }
            } else {
              (false, Vec::new())
            }
          };

          for proc in to_cancel {
            proc.cancel();
          }

          if should_emit {
            on_event(JobEvent {
              id,
              item_index,
              total_items,
              input_path: Arc::clone(&input_path),
              output_path: Arc::clone(&output_path),
              kind: QueueEventKind::Progress(progress),
            });
          }
        });
    }

    let was_cancelled = {
      let mut guard = state.lock().unwrap();
      guard.active_processes.retain(|(job_id, _)| *job_id != id);
      if let Some(item) = guard.item_mut(id) {
        match item.status {
          QueueItemStatus::Processing => {
            item.status = QueueItemStatus::Cancelled;
            item.logs.push(Arc::from("Job cancelled or stopped."));
            true
          }
          QueueItemStatus::Cancelled => true,
          _ => false,
        }
      } else {
        false
      }
    };

    if was_cancelled {
      on_event(JobEvent {
        id,
        item_index,
        total_items,
        input_path,
        output_path,
        kind: QueueEventKind::JobCancelled,
      });
    }
  }
}

struct Job {
  id: usize,
  item_index: usize,
  total_items: usize,
  process: Arc<RenderProcess>,
  input_path: Arc<str>,
  output_path: Arc<str>,
  settings: RenderSettings,
}

impl QueueItem {
  fn apply_progress(&mut self, progress: JobProgress) {
    match progress {
      JobProgress::Starting(_) | JobProgress::Progress { .. } => {
        self.status = QueueItemStatus::Processing;
      }
      JobProgress::Log(line) => self.logs.push(line),
      JobProgress::Completed => self.status = QueueItemStatus::Completed,
      JobProgress::Failed(error) => {
        self.status = QueueItemStatus::Failed(error);
      }
    }
  }
}
