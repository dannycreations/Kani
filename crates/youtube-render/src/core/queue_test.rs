use std::{
  env, fs,
  path::{Path, PathBuf},
  process,
};

use super::{is_same_path, AppState, QueueItemStatus};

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
fn add_file_seeds_settings_from_the_default_preset() {
  let mut state = AppState::new();
  state.add_file("file1.mkv".to_string());

  let settings = &state.queue[0].settings;
  assert!(!settings.single_track);
  assert_eq!(settings.tracks.len(), 3);
  // Preserves preset mix-priority order: Mic -> Discord -> Game.
  assert_eq!(&*settings.tracks[0].name, "Mic");
  assert_eq!(settings.tracks[0].index, 1);
  assert_eq!(settings.tracks[0].offset, -2.0);
  assert_eq!(&*settings.tracks[1].name, "Discord");
  assert_eq!(settings.tracks[1].index, 2);
  assert_eq!(settings.tracks[1].offset, -6.0);
  assert_eq!(&*settings.tracks[2].name, "Game");
  assert_eq!(settings.tracks[2].index, 0);
  assert_eq!(settings.tracks[2].offset, -22.0);
}

#[test]
fn each_input_gets_its_own_mp4_output() {
  let mut state = AppState::new();
  for name in ["file1.mkv", "file2.mkv", "file3.mkv"] {
    state.add_file(name.to_string());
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
  state.add_job(
    "a/clip.mkv".to_string(),
    p2,
    state
      .queue
      .first()
      .map(|q| q.settings.clone())
      .unwrap_or_else(|| {
        crate::ffmpeg::AudioSettings::from_preset(
          &crate::ffmpeg::Preset::builtins()[0],
        )
      }),
  );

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
  assert!(!is_same_path(
    Path::new("dir/a.mp4"),
    Path::new("dir/b.mp4")
  ));
}

#[test]
fn cancel_running_jobs_marks_active_items_cancelled() {
  let mut state = AppState::new();
  let id = state.add_file("file1.mkv".to_string());
  state.is_running = true;
  let _job = state.claim_next_pending().unwrap();
  assert!(state.is_job_active(id));

  let cancelled = state.cancel_running_jobs();
  assert_eq!(cancelled.len(), 1);
  assert!(!state.is_running);
  assert!(!state.is_job_active(id));
  assert_eq!(state.item(id).unwrap().status, QueueItemStatus::Cancelled);
}
