use std::{collections::HashSet, fs, path::PathBuf, sync::Arc};

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;

use crate::ffmpeg::{settings::TrackConfig, AudioSettings, Preset};

#[cfg(test)]
#[path = "cli_test.rs"]
mod cli_test;

#[derive(Debug, Clone, PartialEq)]
pub struct TrackOffsetOverride {
  pub target: String,
  pub offset: f32,
}

#[derive(Debug, Parser)]
#[command(
  name = "youtube-render",
  version,
  about = "Batch audio-normalized video renderer optimized for YouTube",
  arg_required_else_help = true
)]
pub struct Cli {
  /// Input video file(s) to render
  #[arg(
    value_name = "INPUT",
    required_unless_present_any = ["list_presets", "export_preset"]
  )]
  pub inputs: Vec<PathBuf>,

  /// Output MP4 file path (only valid with a single input file)
  #[arg(
    short = 'o',
    long = "output",
    value_name = "FILE",
    conflicts_with = "output_dir"
  )]
  pub output: Option<PathBuf>,

  /// Directory for output MP4 files (defaults to each input file's directory)
  #[arg(long = "output-dir", value_name = "DIR", conflicts_with = "output")]
  pub output_dir: Option<PathBuf>,

  /// Overwrite existing output files instead of appending _1, _2, ... suffixes
  #[arg(short = 'y', long = "overwrite")]
  pub overwrite: bool,

  /// Maximum number of videos to render concurrently
  #[arg(
    short = 'j',
    long = "jobs",
    value_name = "N",
    default_value_t = 1,
    value_parser = parse_positive_usize
  )]
  pub jobs: usize,

  /// Path to the ffmpeg executable
  #[arg(long = "ffmpeg", value_name = "PATH", default_value = "ffmpeg")]
  pub ffmpeg: String,

  /// Stop remaining queued jobs if any job fails
  #[arg(long = "fail-fast")]
  pub fail_fast: bool,

  /// Print resolved jobs, output paths, and audio settings without rendering
  #[arg(long = "dry-run")]
  pub dry_run: bool,

  /// Built-in preset index or name (defaults to preset 0; see --list-presets)
  #[arg(
    long = "preset",
    value_name = "PRESET",
    help_heading = "Audio & Presets",
    conflicts_with_all = ["preset_file", "tracks"]
  )]
  pub preset: Option<String>,

  /// Load audio settings from an INI preset file
  #[arg(
    short = 'p',
    long = "preset-file",
    value_name = "FILE",
    help_heading = "Audio & Presets",
    conflicts_with_all = ["preset", "tracks"]
  )]
  pub preset_file: Option<PathBuf>,

  /// Use single-track mode (2-pass EBU R128 loudnorm only, skip multi-track mix)
  #[arg(
    short = 's',
    long = "single-track",
    help_heading = "Audio & Presets",
    conflicts_with = "multi_track"
  )]
  pub single_track: bool,

  /// Force multi-track mixing mode (overrides single_track in a preset file)
  #[arg(
    long = "multi-track",
    help_heading = "Audio & Presets",
    conflicts_with = "single_track"
  )]
  pub multi_track: bool,

  /// Define a custom audio track as NAME:INDEX:OFFSET (repeatable, replaces preset tracks)
  #[arg(
    long = "track",
    value_name = "NAME:INDEX:OFFSET",
    help_heading = "Audio & Presets",
    value_parser = parse_track_arg,
    conflicts_with_all = ["preset", "preset_file"]
  )]
  pub tracks: Vec<TrackConfig>,

  /// Override a track offset in dB (-60.0..=0.0) by track name or stream index
  #[arg(
    long = "offset",
    value_name = "TRACK=DB",
    help_heading = "Audio & Presets",
    value_parser = parse_offset_arg
  )]
  pub offsets: Vec<TrackOffsetOverride>,

  /// Comma-separated track names or stream indices defining mix anchor priority order
  #[arg(
    long = "track-order",
    value_name = "LIST",
    help_heading = "Audio & Presets"
  )]
  pub track_order: Option<String>,

  /// List built-in presets and exit
  #[arg(long = "list-presets", help_heading = "Audio & Presets")]
  pub list_presets: bool,

  /// Export resolved audio settings to an INI preset file and exit
  #[arg(
    long = "export-preset",
    value_name = "FILE",
    help_heading = "Audio & Presets"
  )]
  pub export_preset: Option<PathBuf>,

  /// Print detailed ffmpeg analysis, mixing, and encoding logs
  #[arg(
    short = 'v',
    long = "verbose",
    help_heading = "Output",
    conflicts_with = "quiet"
  )]
  pub verbose: bool,

  /// Suppress progress bars and informational messages (only print errors)
  #[arg(
    short = 'q',
    long = "quiet",
    help_heading = "Output",
    conflicts_with = "verbose"
  )]
  pub quiet: bool,
}

impl Cli {
  pub fn resolve_audio_settings(&self) -> Result<AudioSettings> {
    let mut settings = if !self.tracks.is_empty() {
      AudioSettings {
        single_track: false,
        tracks: self.tracks.clone(),
      }
    } else if let Some(path) = &self.preset_file {
      let content = fs::read_to_string(path).with_context(|| {
        format!("failed to read preset file '{}'", path.display())
      })?;
      AudioSettings::from_ini(&content).with_context(|| {
        format!("failed to parse preset file '{}'", path.display())
      })?
    } else if let Some(selector) = &self.preset {
      AudioSettings::from_preset(resolve_preset(selector)?)
    } else {
      let default_preset = Preset::builtins()
        .first()
        .ok_or_else(|| anyhow!("no built-in presets configured"))?;
      AudioSettings::from_preset(default_preset)
    };

    if self.single_track {
      settings.single_track = true;
    } else if self.multi_track {
      settings.single_track = false;
    }

    if let Some(order) = &self.track_order {
      apply_track_order(&mut settings.tracks, order)?;
    }

    for override_entry in &self.offsets {
      apply_offset_override(&mut settings.tracks, override_entry)?;
    }

    validate_audio_settings(&settings)?;
    Ok(settings)
  }
}

fn parse_positive_usize(s: &str) -> std::result::Result<usize, String> {
  let n: usize = s
    .trim()
    .parse()
    .map_err(|_| format!("invalid integer '{s}'"))?;
  if n == 0 {
    return Err("value must be at least 1".to_string());
  }
  Ok(n)
}

fn validate_offset(db: f32) -> std::result::Result<f32, String> {
  if !db.is_finite() || !(-60.0..=0.0).contains(&db) {
    return Err(format!(
      "offset must be a finite number between -60.0 and 0.0 dB (got {db})"
    ));
  }
  Ok(db)
}

fn validate_track_name(name: &str) -> std::result::Result<(), String> {
  if name.is_empty() {
    return Err("track name cannot be empty".to_string());
  }
  if !name
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
  {
    return Err(format!(
      "track name '{name}' may only contain ASCII letters, digits, '_', or '-'"
    ));
  }
  if matches!(name.to_ascii_lowercase().as_str(), "mixed" | "out") {
    return Err(format!(
      "track name '{name}' is reserved for internal ffmpeg filter pads"
    ));
  }
  Ok(())
}

fn parse_track_arg(s: &str) -> std::result::Result<TrackConfig, String> {
  let (rest, offset_str) = s.rsplit_once(':').ok_or_else(|| {
    "expected NAME:INDEX:OFFSET (e.g. Mic:1:-2.0)".to_string()
  })?;
  let (name, index_str) = rest.rsplit_once(':').ok_or_else(|| {
    "expected NAME:INDEX:OFFSET (e.g. Mic:1:-2.0)".to_string()
  })?;

  let name = name.trim();
  validate_track_name(name)?;

  let index: usize = index_str
    .trim()
    .parse()
    .map_err(|_| format!("invalid stream index '{index_str}'"))?;
  let offset: f32 = offset_str
    .trim()
    .parse()
    .map_err(|_| format!("invalid offset '{offset_str}'"))?;
  let offset = validate_offset(offset)?;

  Ok(TrackConfig {
    name: Arc::from(name),
    index,
    offset,
  })
}

fn parse_offset_arg(
  s: &str,
) -> std::result::Result<TrackOffsetOverride, String> {
  let (target, offset_str) = s
    .split_once('=')
    .ok_or_else(|| "expected TRACK=DB (e.g. Mic=-4.0)".to_string())?;
  let target = target.trim();
  if target.is_empty() {
    return Err("track selector before '=' cannot be empty".to_string());
  }
  let offset: f32 = offset_str
    .trim()
    .parse()
    .map_err(|_| format!("invalid offset '{offset_str}'"))?;
  let offset = validate_offset(offset)?;

  Ok(TrackOffsetOverride {
    target: target.to_string(),
    offset,
  })
}

fn resolve_preset(selector: &str) -> Result<&'static Preset> {
  let builtins = Preset::builtins();
  if let Ok(idx) = selector.trim().parse::<usize>() {
    return builtins.get(idx).ok_or_else(|| {
      anyhow!(
        "unknown preset index {idx} (available indices: 0..{})",
        builtins.len()
      )
    });
  }

  let needle = selector.trim().to_ascii_lowercase();
  if let Some(exact) = builtins
    .iter()
    .find(|p| p.name.to_ascii_lowercase() == needle)
  {
    return Ok(exact);
  }
  let matches: Vec<_> = builtins
    .iter()
    .filter(|p| p.name.to_ascii_lowercase().contains(&needle))
    .collect();
  match matches.as_slice() {
    [single] => Ok(*single),
    [] => Err(anyhow!(
      "unknown preset '{selector}'; run --list-presets to see available presets"
    )),
    _ => Err(anyhow!(
      "preset '{selector}' is ambiguous; run --list-presets to see available presets"
    )),
  }
}

fn find_track_index(tracks: &[TrackConfig], selector: &str) -> Option<usize> {
  if let Some(pos) = tracks
    .iter()
    .position(|t| t.name.eq_ignore_ascii_case(selector))
  {
    return Some(pos);
  }
  if let Ok(stream_idx) = selector.parse::<usize>() {
    return tracks.iter().position(|t| t.index == stream_idx);
  }
  None
}

fn format_available_tracks(tracks: &[TrackConfig]) -> String {
  tracks
    .iter()
    .map(|t| format!("{} (stream {})", t.name, t.index))
    .collect::<Vec<_>>()
    .join(", ")
}

fn apply_track_order(tracks: &mut Vec<TrackConfig>, order: &str) -> Result<()> {
  if tracks.is_empty() {
    bail!("cannot apply --track-order when no tracks are configured");
  }

  let mut claimed = vec![false; tracks.len()];
  let mut reordered = Vec::with_capacity(tracks.len());

  for raw in order.split(',') {
    let token = raw.trim();
    if token.is_empty() {
      bail!("--track-order entries cannot be empty");
    }
    let pos = find_track_index(tracks, token).ok_or_else(|| {
      anyhow!(
        "unknown track '{}' in --track-order (available: {})",
        token,
        format_available_tracks(tracks)
      )
    })?;
    if claimed[pos] {
      bail!("duplicate track '{}' in --track-order", token);
    }
    claimed[pos] = true;
    reordered.push(tracks[pos].clone());
  }

  if reordered.len() != tracks.len() {
    let missing: Vec<_> = tracks
      .iter()
      .enumerate()
      .filter(|(i, _)| !claimed[*i])
      .map(|(_, t)| t.name.as_ref())
      .collect();
    bail!(
      "--track-order must include all tracks (missing: {})",
      missing.join(", ")
    );
  }

  *tracks = reordered;
  Ok(())
}

fn apply_offset_override(
  tracks: &mut [TrackConfig],
  override_entry: &TrackOffsetOverride,
) -> Result<()> {
  let pos =
    find_track_index(tracks, &override_entry.target).ok_or_else(|| {
      anyhow!(
        "unknown track '{}' in --offset (available: {})",
        override_entry.target,
        format_available_tracks(tracks)
      )
    })?;
  tracks[pos].offset = override_entry.offset;
  Ok(())
}

fn validate_audio_settings(settings: &AudioSettings) -> Result<()> {
  if !settings.single_track && settings.tracks.is_empty() {
    bail!(
      "multi-track mode requires at least one audio track (use --single-track or configure tracks)"
    );
  }

  let mut seen_names = HashSet::with_capacity(settings.tracks.len());
  let mut seen_indices = HashSet::with_capacity(settings.tracks.len());
  for track in &settings.tracks {
    validate_track_name(&track.name).map_err(|e| anyhow!(e))?;
    if !track.offset.is_finite() {
      bail!("track '{}' has a non-finite offset", track.name);
    }
    if !seen_names.insert(track.name.to_ascii_lowercase()) {
      bail!("duplicate track name '{}'", track.name);
    }
    if !seen_indices.insert(track.index) {
      bail!("duplicate audio stream index {}", track.index);
    }
  }
  Ok(())
}
