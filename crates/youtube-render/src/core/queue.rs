use std::{
  ffi::OsStr,
  mem,
  path::{Component, Path, PathBuf},
  sync::Arc,
};

use crate::ffmpeg::RenderProcess;

#[cfg(test)]
#[path = "queue_test.rs"]
mod queue_test;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueItemStatus {
  Pending,
  Processing,
  Completed,
  Failed,
  Cancelled,
}

fn normalize_lexical(path: &Path) -> PathBuf {
  let mut comps: Vec<Component<'_>> = Vec::new();
  for comp in path.components() {
    match comp {
      Component::CurDir => {}
      Component::ParentDir => match comps.last() {
        Some(Component::Normal(_)) => {
          comps.pop();
        }
        Some(Component::RootDir) => {}
        _ => comps.push(comp),
      },
      _ => comps.push(comp),
    }
  }
  comps.into_iter().collect()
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

#[derive(Debug, Clone)]
pub struct QueueItem {
  pub input_path: Arc<str>,
  pub output_path: Arc<str>,
  pub status: QueueItemStatus,
}

pub struct ClaimedJob {
  pub index: usize,
  pub total: usize,
  pub input_path: Arc<str>,
  pub output_path: Arc<str>,
  pub process: Arc<RenderProcess>,
}

pub enum JobFinish {
  Completed,
  Failed(Vec<Arc<RenderProcess>>),
  Cancelled,
}

pub struct AppState {
  pub queue: Vec<QueueItem>,
  pub parallel_jobs: usize,
  cancelled: bool,
  active_processes: Vec<(usize, Arc<RenderProcess>)>,
}

impl AppState {
  pub fn new() -> Self {
    Self {
      queue: Vec::new(),
      parallel_jobs: 1,
      cancelled: false,
      active_processes: Vec::new(),
    }
  }

  pub fn compute_output_path(
    &self,
    input_path: &str,
    output_dir: Option<&Path>,
    overwrite: bool,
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
      is_same_path(input, path)
        || (!overwrite && path.exists())
        || self
          .queue
          .iter()
          .any(|item| is_same_path(Path::new(&*item.output_path), path))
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

  pub fn add_job(&mut self, input_path: String, output_path: String) -> usize {
    let index = self.queue.len();
    self.queue.push(QueueItem {
      input_path: Arc::from(input_path),
      output_path: Arc::from(output_path),
      status: QueueItemStatus::Pending,
    });
    index
  }

  pub fn worker_count(&self) -> usize {
    if self.cancelled {
      return 0;
    }
    let pending = self
      .queue
      .iter()
      .filter(|item| item.status == QueueItemStatus::Pending)
      .count();
    self.parallel_jobs.max(1).min(pending)
  }

  pub fn claim_next_pending(&mut self) -> Option<ClaimedJob> {
    if self.cancelled {
      return None;
    }
    let total = self.queue.len();
    let index = self
      .queue
      .iter()
      .position(|item| item.status == QueueItemStatus::Pending)?;
    let item = &mut self.queue[index];
    item.status = QueueItemStatus::Processing;

    let process = Arc::new(RenderProcess::new());
    self.active_processes.push((index, Arc::clone(&process)));
    Some(ClaimedJob {
      index,
      total,
      input_path: Arc::clone(&item.input_path),
      output_path: Arc::clone(&item.output_path),
      process,
    })
  }

  pub fn finish_job(
    &mut self,
    index: usize,
    succeeded: bool,
    process_cancelled: bool,
    fail_fast: bool,
  ) -> JobFinish {
    let was_active = if let Some(pos) =
      self.active_processes.iter().position(|(i, _)| *i == index)
    {
      self.active_processes.swap_remove(pos);
      true
    } else {
      false
    };

    let item = &mut self.queue[index];
    if !was_active
      || item.status == QueueItemStatus::Cancelled
      || process_cancelled
    {
      item.status = QueueItemStatus::Cancelled;
      return JobFinish::Cancelled;
    }

    if succeeded {
      item.status = QueueItemStatus::Completed;
      JobFinish::Completed
    } else {
      item.status = QueueItemStatus::Failed;
      let to_cancel = if fail_fast {
        self.cancel_running_jobs()
      } else {
        Vec::new()
      };
      JobFinish::Failed(to_cancel)
    }
  }

  pub fn cancel_running_jobs(&mut self) -> Vec<Arc<RenderProcess>> {
    self.cancelled = true;
    let active = mem::take(&mut self.active_processes);
    let mut processes = Vec::with_capacity(active.len());
    for (index, proc) in active {
      if let Some(item) = self.queue.get_mut(index) {
        item.status = QueueItemStatus::Cancelled;
      }
      processes.push(proc);
    }
    processes
  }
}
