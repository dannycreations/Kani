use std::sync::Arc;

use super::{
  append_filter_args, compute_master_gain, compute_mix_volumes, master_filter,
  TrackStats,
};
use crate::ffmpeg::settings::TrackConfig;

fn three_tracks(
  mic_offset: f32,
  discord_offset: f32,
  game_offset: f32,
) -> Vec<TrackConfig> {
  vec![
    TrackConfig {
      name: Arc::from("Mic"),
      index: 1,
      offset: mic_offset,
    },
    TrackConfig {
      name: Arc::from("Discord"),
      index: 2,
      offset: discord_offset,
    },
    TrackConfig {
      name: Arc::from("Game"),
      index: 0,
      offset: game_offset,
    },
  ]
}

fn stats(lufs: f32, peak: f32) -> TrackStats {
  TrackStats {
    integrated_lufs: Some(lufs),
    true_peak_db: Some(peak),
  }
}

#[test]
fn test_compute_mix_hierarchy() {
  let tracks = three_tracks(-2.0, -6.0, -16.0);

  let compute = |m: (f32, f32), d: (f32, f32), g: (f32, f32)| {
    let computed = compute_mix_volumes(
      &tracks,
      &[stats(m.0, m.1), stats(d.0, d.1), stats(g.0, g.1)],
    )
    .unwrap();
    (computed[0], computed[1], computed[2])
  };

  // Case 1: Normal levels within headroom (no shift needed)
  assert_eq!(
    compute((-20.0, -8.0), (-25.0, -12.0), (-30.0, -16.0)),
    (0.0, 1.0, -4.0)
  );

  // Case 2: Quiet tracks boosted cleanly up to headroom limit
  assert_eq!(
    compute((-38.0, -24.0), (-42.0, -28.0), (-44.0, -30.0)),
    (18.0, 18.0, 10.0)
  );

  // Case 3: Hot peaks shifted uniformly so relative offsets hold without clipping
  assert_eq!(
    compute((-28.0, -6.0), (-28.0, -6.0), (-30.0, -5.9)),
    (0.0, -4.0, -12.0)
  );

  // Case 4: Muted middle track (Discord silent) keeps Mic/Game exact
  assert_eq!(
    compute((-20.0, -8.0), (-70.0, f32::NEG_INFINITY), (-30.0, -16.0)),
    (0.0, -6.0, -4.0)
  );

  // Case 5: Primary track (Mic) muted -> dynamically anchors on Discord
  assert_eq!(
    compute((-70.0, f32::NEG_INFINITY), (-25.0, -10.0), (-18.0, -3.0)),
    (-2.0, 4.0, -13.0)
  );

  // Case 6: Sub-floor LUFS with stray peak is safely capped below -6 dBTP
  let zero_offset_game = three_tracks(-2.0, -6.0, 0.0);
  let capped = compute_mix_volumes(
    &zero_offset_game,
    &[stats(-20.0, -8.0), stats(-25.0, -12.0), stats(-70.0, -2.0)],
  )
  .unwrap();
  assert_eq!(capped, [0.0, 1.0, -4.0]);

  // Case 7: All tracks silent -> attenuates by offsets only
  assert_eq!(
    compute(
      (-70.0, f32::NEG_INFINITY),
      (-70.0, f32::NEG_INFINITY),
      (-70.0, f32::NEG_INFINITY),
    ),
    (-2.0, -6.0, -16.0)
  );
}

#[test]
fn test_compute_master_gain() {
  let track_stats =
    [stats(-26.1, -6.0), stats(-25.4, -6.0), stats(-38.8, -4.2)];
  let vols = [0.0, -4.7, -7.3];

  // Sparse speech pulls mixed_i to -43 LUFS, but gain is capped by
  // Mic's active level (-26.1 LUFS -> -14.0 LUFS = +12.1 dB).
  assert!(
    (compute_master_gain(&track_stats, &vols, -43.0) - 12.1).abs() < 0.01
  );

  // Overlapping speech louder than -14 LUFS attenuates cleanly.
  assert!(
    (compute_master_gain(&track_stats, &vols, -11.0) - (-3.0)).abs() < 0.01
  );

  assert_eq!(
    master_filter(12.1),
    "volume=12.10dB,alimiter=level=false:limit=0.841:attack=5:release=50:latency=true"
  );
}

#[test]
fn test_append_filter_args() {
  let tracks = three_tracks(-2.0, -6.0, -16.0);

  let mut mixed_encode = Vec::new();
  append_filter_args(
    &mut mixed_encode,
    &tracks,
    Some(&[-2.0, -1.0, -6.0]),
    "loudnorm=I=-14",
    true,
  );
  assert_eq!(
    mixed_encode,
    [
      "-filter_complex",
      "[0:a:1]volume=-2.0dB[mic];[0:a:2]volume=-1.0dB[discord];[0:a:0]volume=-6.0dB[game];[mic][discord][game]amix=inputs=3:weights='1 1 1':dropout_transition=2:normalize=0[mixed];[mixed]loudnorm=I=-14[out]",
      "-map",
      "0:v:0",
      "-map",
      "[out]",
    ]
  );

  let mut mixed_analysis = Vec::new();
  append_filter_args(
    &mut mixed_analysis,
    &tracks,
    Some(&[-2.0, -1.0, -6.0]),
    "loudnorm=I=-14",
    false,
  );
  assert_eq!(
    mixed_analysis,
    [
      "-filter_complex",
      "[0:a:1]volume=-2.0dB[mic];[0:a:2]volume=-1.0dB[discord];[0:a:0]volume=-6.0dB[game];[mic][discord][game]amix=inputs=3:weights='1 1 1':dropout_transition=2:normalize=0[mixed];[mixed]loudnorm=I=-14[out]",
      "-map",
      "[out]",
    ]
  );

  let mut loudnorm_encode = Vec::new();
  append_filter_args(
    &mut loudnorm_encode,
    &tracks,
    None,
    "loudnorm=I=-14",
    true,
  );
  assert_eq!(loudnorm_encode, ["-af", "loudnorm=I=-14"]);

  let mut loudnorm_analysis = Vec::new();
  append_filter_args(
    &mut loudnorm_analysis,
    &tracks,
    None,
    "loudnorm=I=-14",
    false,
  );
  assert_eq!(loudnorm_analysis, ["-vn", "-af", "loudnorm=I=-14"]);
}
