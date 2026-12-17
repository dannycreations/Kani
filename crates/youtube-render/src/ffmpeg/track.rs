use std::fmt::Write as _;

use crate::ffmpeg::{settings::TrackConfig, AudioSettings};

#[cfg(test)]
#[path = "track_test.rs"]
mod track_test;

const MIN_GAIN_DB: f32 = -100.0;
const MAX_GAIN_DB: f32 = 30.0;
const SILENCE_LUFS_FLOOR: f32 = -60.0;
const SILENCE_PEAK_FLOOR: f32 = -50.0;
const ANCHOR_TARGET_LUFS: f32 = -20.0;
const MAX_TRACK_PEAK_DB: f32 = -6.0;
const TARGET_INTEGRATED_LUFS: f32 = -14.0;
const MIN_MASTER_GAIN_DB: f32 = -30.0;
const MAX_MASTER_GAIN_DB: f32 = 24.0;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TrackStats {
  pub integrated_lufs: Option<f32>,
  pub true_peak_db: Option<f32>,
}

fn is_active(lufs: f32, peak: f32) -> bool {
  lufs > SILENCE_LUFS_FLOOR && peak > SILENCE_PEAK_FLOOR
}

fn silent_gain(offset: f32, peak: f32) -> f32 {
  let mut gain = offset.clamp(MIN_GAIN_DB, 0.0);
  if peak.is_finite() {
    gain = gain.min((MAX_TRACK_PEAK_DB - peak).clamp(MIN_GAIN_DB, 0.0));
  }
  gain
}

fn build_mix_filter_complex(
  tracks: &[TrackConfig],
  volumes: &[f32],
  post_mix_filter: &str,
) -> String {
  let mut inputs = String::new();
  let mut filter_parts = Vec::with_capacity(tracks.len());
  for (i, track) in tracks.iter().enumerate() {
    let label = track.name.to_lowercase();
    let vol = volumes.get(i).copied().unwrap_or(0.0);
    filter_parts
      .push(format!("[0:a:{}]volume={vol:.1}dB[{label}]", track.index));
    let _ = write!(inputs, "[{label}]");
  }

  format!(
    "{};{inputs}amix=inputs={}:weights='{}':dropout_transition=2:normalize=0[mixed];[mixed]{post_mix_filter}[out]",
    filter_parts.join(";"),
    tracks.len(),
    vec!["1"; tracks.len()].join(" "),
  )
}

pub fn append_filter_args(
  args: &mut Vec<String>,
  tracks: &[TrackConfig],
  volumes: Option<&[f32]>,
  audio_filter: &str,
) {
  match volumes {
    Some(vols) => {
      args.push("-filter_complex".to_string());
      args.push(build_mix_filter_complex(tracks, vols, audio_filter));
      args.push("-map".to_string());
      args.push("0:v:0".to_string());
      args.push("-map".to_string());
      args.push("[out]".to_string());
    }
    None => {
      args.push("-af".to_string());
      args.push(audio_filter.to_string());
    }
  }
}

pub fn compute_master_gain(
  settings: &AudioSettings,
  track_stats: &[TrackStats],
  volumes: &[f32],
  mixed_i: f32,
) -> f32 {
  let mut gain = TARGET_INTEGRATED_LUFS - mixed_i;

  // Cap by the loudest active track so long silent pauses never overdrive
  // speech or swell quiet game audio up to compensate.
  let max_active_post_lufs = settings
    .tracks
    .iter()
    .zip(track_stats)
    .zip(volumes)
    .filter_map(|((_, stats), &vol)| {
      let lufs = stats.integrated_lufs?;
      let peak = stats.true_peak_db?;
      is_active(lufs, peak).then_some(lufs + vol)
    })
    .reduce(f32::max);

  if let Some(max_lufs) = max_active_post_lufs {
    gain = gain.min(TARGET_INTEGRATED_LUFS - max_lufs);
  }

  gain.clamp(MIN_MASTER_GAIN_DB, MAX_MASTER_GAIN_DB)
}

pub fn master_filter(gain_db: f32) -> String {
  format!(
    "volume={gain_db:.2}dB,alimiter=level=false:limit=0.841:attack=5:release=50:latency=true"
  )
}

pub fn compute_mix_volumes(
  settings: &AudioSettings,
  track_stats: &[TrackStats],
) -> Option<Vec<f32>> {
  let count = settings.tracks.len();
  if count == 0 || track_stats.len() < count {
    return None;
  }

  let mut measured = Vec::with_capacity(count);
  for stats in &track_stats[..count] {
    measured.push((stats.integrated_lufs?, stats.true_peak_db?));
  }

  let Some(anchor_idx) = measured
    .iter()
    .position(|&(lufs, peak)| is_active(lufs, peak))
  else {
    return Some(
      settings
        .tracks
        .iter()
        .zip(&measured)
        .map(|(t, &(_, peak))| silent_gain(t.offset, peak))
        .collect(),
    );
  };

  let (anchor_lufs, _) = measured[anchor_idx];
  let anchor_offset = settings.tracks[anchor_idx].offset;
  let anchor_gain =
    (ANCHOR_TARGET_LUFS - anchor_lufs).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
  let anchor_post_lufs = anchor_lufs + anchor_gain;

  let mut gains = Vec::with_capacity(count);
  let mut active = Vec::with_capacity(count);
  for (&(lufs, peak), track) in measured.iter().zip(&settings.tracks) {
    if is_active(lufs, peak) {
      let target_lufs = anchor_post_lufs + (track.offset - anchor_offset);
      let gain = (target_lufs - lufs).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
      gains.push(gain);
      active.push(true);
    } else {
      gains.push(silent_gain(track.offset, peak));
      active.push(false);
    }
  }

  // Shift all active tracks equally if any peak would exceed safe headroom
  // before amix, keeping relative track balance exact.
  let max_active_post_peak = gains
    .iter()
    .zip(&measured)
    .zip(&active)
    .filter_map(|((&gain, &(_, peak)), &is_act)| {
      (is_act && peak.is_finite()).then_some(peak + gain)
    })
    .reduce(f32::max);

  if let Some(max_peak) = max_active_post_peak {
    let excess = max_peak - MAX_TRACK_PEAK_DB;
    if excess > 0.0 {
      for (gain, &is_act) in gains.iter_mut().zip(&active) {
        if is_act {
          *gain = (*gain - excess).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        }
      }
    }
  }

  Some(gains)
}
