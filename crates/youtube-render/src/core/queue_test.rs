use std::{
  env, fs,
  path::{Path, PathBuf},
  process,
};

use super::{is_same_path, AppState, JobFinish, QueueItemStatus};

fn outputs(state: &AppState) -> Vec<&str> {
  state.queue.iter().map(|item| &*item.output_path).collect()
}

fn make_temp_dir(name: &str) -> PathBuf {
  let dir = env::temp_dir().join(format!(
    "youtube_render_queue_test_{}_{}",
    process::id(),
    name
  ));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  dir
}

#[test]
fn each_input_gets_its_own_mp4_output() {
  let mut state = AppState::new();
  for name in ["file1.mkv", "file2.mkv", "file3.mkv"] {
    let out = state.compute_output_path(name, None, false);
    state.add_job(name.to_string(), out);
  }
  assert_eq!(outputs(&state), ["file1.mp4", "file2.mp4", "file3.mp4"]);
}

#[test]
fn output_path_handles_output_dir_overwrite_and_same_file_protection() {
  let dir = make_temp_dir("paths");
  let out_dir = dir.join("out");
  fs::create_dir_all(&out_dir).unwrap();
  let existing_mp4 = out_dir.join("clip.mp4");
  fs::write(&existing_mp4, b"existing").unwrap();

  let mut state = AppState::new();

  // Does not overwrite existing file when overwrite == false.
  let p1 = state.compute_output_path("a/clip.mkv", Some(&out_dir), false);
  assert_eq!(Path::new(&p1), out_dir.join("clip_1.mp4"));

  // Overwrites existing file when overwrite == true.
  let p2 = state.compute_output_path("a/clip.mkv", Some(&out_dir), true);
  assert_eq!(Path::new(&p2), existing_mp4);
  state.add_job("a/clip.mkv".to_string(), p2);

  // Same-batch duplicate filename still deduplicates even with overwrite == true.
  let p3 = state.compute_output_path("b/clip.mkv", Some(&out_dir), true);
  assert_eq!(Path::new(&p3), out_dir.join("clip_1.mp4"));

  // MP4 input never overwrites itself in-place even when overwrite == true.
  let same_dir_mp4 = dir.join("source.mp4");
  let p4 =
    state.compute_output_path(&same_dir_mp4.to_string_lossy(), None, true);
  assert_eq!(Path::new(&p4), dir.join("source_1.mp4"));

  let _ = fs::remove_dir_all(&dir);
}

#[test]
fn is_same_path_normalizes_dot_segments() {
  assert!(is_same_path(
    Path::new("video.mp4"),
    Path::new("./video.mp4")
  ));
  assert!(is_same_path(
    Path::new("dir/sub/../video.mp4"),
    Path::new("dir/video.mp4")
  ));
  assert!(is_same_path(
    Path::new("../sub/../video.mp4"),
    Path::new("../video.mp4")
  ));
  assert!(is_same_path(
    Path::new("/../video.mp4"),
    Path::new("/video.mp4")
  ));
  assert!(!is_same_path(
    Path::new("../../video.mp4"),
    Path::new("video.mp4")
  ));
  assert!(!is_same_path(
    Path::new("dir/a.mp4"),
    Path::new("dir/b.mp4")
  ));
}

#[test]
fn cancel_running_jobs_marks_active_items_cancelled_and_blocks_new_claims() {
  let mut state = AppState::new();
  let idx1 = state.add_job("file1.mkv".to_string(), "file1.mp4".to_string());
  let idx2 = state.add_job("file2.mkv".to_string(), "file2.mp4".to_string());

  let job1 = state.claim_next_pending().unwrap();
  assert_eq!(job1.index, idx1);
  assert_eq!(state.queue[idx1].status, QueueItemStatus::Processing);
  assert!(state.active_processes.iter().any(|(i, _)| *i == idx1));

  let cancelled = state.cancel_running_jobs();
  assert_eq!(cancelled.len(), 1);
  assert!(state.active_processes.is_empty());
  assert_eq!(state.queue[idx1].status, QueueItemStatus::Cancelled);
  assert_eq!(state.queue[idx2].status, QueueItemStatus::Pending);
  assert_eq!(state.worker_count(), 0);
  assert!(state.claim_next_pending().is_none());
}

#[test]
fn finish_job_handles_completion_and_fail_fast() {
  let mut state = AppState::new();
  state.parallel_jobs = 2;
  let idx0 = state.add_job("a.mkv".to_string(), "a.mp4".to_string());
  let idx1 = state.add_job("b.mkv".to_string(), "b.mp4".to_string());
  let idx2 = state.add_job("c.mkv".to_string(), "c.mp4".to_string());
  assert_eq!(state.worker_count(), 2);

  let _j0 = state.claim_next_pending().unwrap();
  let j1 = state.claim_next_pending().unwrap();

  assert!(matches!(
    state.finish_job(idx0, true, false, true),
    JobFinish::Completed
  ));
  assert_eq!(state.queue[idx0].status, QueueItemStatus::Completed);

  let j2 = state.claim_next_pending().unwrap();
  match state.finish_job(j1.index, false, false, true) {
    JobFinish::Failed(to_cancel) => assert_eq!(to_cancel.len(), 1),
    _ => panic!("expected JobFinish::Failed"),
  }
  assert_eq!(state.queue[idx1].status, QueueItemStatus::Failed);
  assert_eq!(state.queue[idx2].status, QueueItemStatus::Cancelled);
  assert!(matches!(
    state.finish_job(j2.index, false, true, true),
    JobFinish::Cancelled
  ));
}
