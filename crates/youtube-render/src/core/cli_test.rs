use std::{env, fs, path::PathBuf, process};

use clap::Parser;

use crate::{core::cli::Cli, ffmpeg::AudioSettings};

fn parse(args: &[&str]) -> std::result::Result<Cli, clap::Error> {
  let mut argv = vec!["youtube-render"];
  argv.extend_from_slice(args);
  Cli::try_parse_from(argv)
}

fn temp_file(name: &str) -> PathBuf {
  env::temp_dir().join(format!(
    "youtube_render_cli_test_{}_{}",
    process::id(),
    name
  ))
}

#[test]
fn parses_multiple_inputs_and_defaults() {
  let cli = parse(&["a.mkv", "b.mkv", "-j", "3"]).unwrap();
  assert_eq!(cli.inputs, [PathBuf::from("a.mkv"), PathBuf::from("b.mkv")]);
  assert_eq!(cli.jobs, 3);
  assert_eq!(cli.ffmpeg, "ffmpeg");
  assert!(!cli.overwrite);
  assert!(!cli.single_track);

  let settings = cli.resolve_audio_settings().unwrap();
  assert!(!settings.single_track);
  assert_eq!(settings.tracks.len(), 3);
  assert_eq!(&*settings.tracks[0].name, "Mic");
  assert_eq!(settings.tracks[0].offset, -2.0);
}

#[test]
fn rejects_invalid_jobs_and_conflicting_flags() {
  assert!(parse(&["a.mkv", "-j", "0"]).is_err());
  assert!(parse(&["a.mkv", "-o", "out.mp4", "--output-dir", "out"]).is_err());
  assert!(parse(&["a.mkv", "--single-track", "--multi-track"]).is_err());
  assert!(parse(&["a.mkv", "--verbose", "--quiet"]).is_err());
  assert!(parse(&["a.mkv", "--preset", "0", "--preset-file", "p.ini"]).is_err());
  assert!(parse(&["a.mkv", "--preset", "0", "--track", "Mic:1:-2"]).is_err());
}

#[test]
fn allows_list_and_export_without_inputs() {
  let list_cli = parse(&["--list-presets"]).unwrap();
  assert!(list_cli.list_presets);
  assert!(list_cli.inputs.is_empty());

  let export_cli = parse(&["--export-preset", "mix.ini"]).unwrap();
  assert_eq!(export_cli.export_preset, Some(PathBuf::from("mix.ini")));
  assert!(export_cli.inputs.is_empty());
}

#[test]
fn preset_resolution_supports_index_and_name() {
  let by_idx = parse(&["a.mkv", "--preset", "0"]).unwrap();
  assert!(by_idx.resolve_audio_settings().is_ok());

  let by_name = parse(&["a.mkv", "--preset", "3-track"]).unwrap();
  assert!(by_name.resolve_audio_settings().is_ok());

  let bad = parse(&["a.mkv", "--preset", "99"]).unwrap();
  assert!(bad.resolve_audio_settings().is_err());
}

#[test]
fn custom_tracks_and_validation() {
  let cli =
    parse(&["a.mkv", "--track", "Voice:1:-1.5", "--track", "Music:0:-18"])
      .unwrap();
  let settings = cli.resolve_audio_settings().unwrap();
  assert_eq!(settings.tracks.len(), 2);
  assert_eq!(&*settings.tracks[0].name, "Voice");
  assert_eq!(settings.tracks[0].index, 1);
  assert_eq!(settings.tracks[0].offset, -1.5);
  assert_eq!(&*settings.tracks[1].name, "Music");
  assert_eq!(settings.tracks[1].index, 0);
  assert_eq!(settings.tracks[1].offset, -18.0);

  // Reserved ffmpeg pad names or invalid ranges fail.
  assert!(parse(&["a.mkv", "--track", "out:0:-2"]).is_err());
  assert!(parse(&["a.mkv", "--track", "mixed:0:-2"]).is_err());
  assert!(parse(&["a.mkv", "--track", "Mic:0:5"]).is_err());

  // Duplicate track names or stream indices fail before applying overrides.
  let dup_idx =
    parse(&["a.mkv", "--track", "Mic:0:-2", "--track", "Game:0:-10"]).unwrap();
  assert!(dup_idx.resolve_audio_settings().is_err());

  let dup_name_with_order = parse(&[
    "a.mkv",
    "--track",
    "Mic:0:-2",
    "--track",
    "mic:1:-10",
    "--track-order",
    "0,1",
  ])
  .unwrap();
  assert!(dup_name_with_order.resolve_audio_settings().is_err());
}

#[test]
fn offsets_and_track_order_apply_cleanly() {
  let cli = parse(&[
    "a.mkv",
    "--track-order",
    "discord,0,Mic",
    "--offset",
    "mic=-4.5",
    "--offset",
    "0=-15",
  ])
  .unwrap();
  let settings = cli.resolve_audio_settings().unwrap();
  assert_eq!(&*settings.tracks[0].name, "Discord");
  assert_eq!(&*settings.tracks[1].name, "Game");
  assert_eq!(settings.tracks[1].offset, -15.0);
  assert_eq!(&*settings.tracks[2].name, "Mic");
  assert_eq!(settings.tracks[2].offset, -4.5);

  let missing_order = parse(&["a.mkv", "--track-order", "Mic,Game"]).unwrap();
  assert!(missing_order.resolve_audio_settings().is_err());

  let bad_offset = parse(&["a.mkv", "--offset", "Nope=-2"]).unwrap();
  assert!(bad_offset.resolve_audio_settings().is_err());
}

#[test]
fn preset_file_round_trip_with_single_and_multi_track_overrides() {
  let path = temp_file("preset.ini");
  let initial = parse(&[
    "--single-track",
    "--offset",
    "Game=-18.0",
    "--export-preset",
    path.to_str().unwrap(),
  ])
  .unwrap()
  .resolve_audio_settings()
  .unwrap();

  fs::write(&path, initial.to_ini()).unwrap();

  let loaded = parse(&["a.mkv", "--preset-file", path.to_str().unwrap()])
    .unwrap()
    .resolve_audio_settings()
    .unwrap();
  assert_eq!(loaded, initial);
  assert!(loaded.single_track);

  let forced_multi = parse(&[
    "a.mkv",
    "--preset-file",
    path.to_str().unwrap(),
    "--multi-track",
  ])
  .unwrap()
  .resolve_audio_settings()
  .unwrap();
  assert!(!forced_multi.single_track);
  assert_eq!(
    AudioSettings::from_ini(&forced_multi.to_ini()).unwrap(),
    forced_multi
  );

  let _ = fs::remove_file(&path);
}
