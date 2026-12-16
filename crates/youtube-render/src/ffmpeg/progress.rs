use std::sync::Arc;

#[cfg(test)]
#[path = "progress_test.rs"]
mod progress_test;

#[derive(Debug, Clone)]
pub struct LoudnormResult {
  pub input_i: f32,
  pub input_lra: f32,
  pub input_tp: f32,
  pub input_thresh: f32,
  pub target_offset: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepType {
  MixComputation,
  AudioAnalysis,
  VideoEncoding,
}

impl StepType {
  pub fn name(self) -> &'static str {
    match self {
      Self::MixComputation => "Mix Computation",
      Self::AudioAnalysis => "Audio Analysis",
      Self::VideoEncoding => "Video Encoding",
    }
  }
}

#[derive(Debug, Clone)]
pub enum JobProgress {
  Starting(StepType),
  Log(Arc<str>),
  Progress {
    step: StepType,
    percent: f32,
    speed: Option<Arc<str>>,
    time_str: Option<Arc<str>>,
  },
  Completed,
  Failed(Arc<str>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum VolumeType {
  Mean,
  Max,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VolumeDetectInfo {
  pub track_index: usize,
  pub volume_type: VolumeType,
  pub volume_db: f32,
}

pub fn extract_loudnorm_val(line: &str, key: &str) -> Option<f32> {
  let (_, after_key) = line.split_once(key)?;
  let (_, after_colon) = after_key.split_once(':')?;
  let (_, after_quote) = after_colon.split_once('"')?;
  let (val_str, _) = after_quote.split_once('"')?;
  val_str.trim().parse().ok()
}

pub fn parse_duration(line: &str) -> Option<f32> {
  let (_, rest) = line.split_once("Duration:")?;
  let time_str = rest.split(',').next()?.trim();
  let mut parts = time_str.split(':');

  let hours: f32 = parts.next()?.trim().parse().ok()?;
  let minutes: f32 = parts.next()?.trim().parse().ok()?;
  let seconds: f32 = parts.next()?.trim().parse().ok()?;

  parts
    .next()
    .is_none()
    .then_some(hours * 3600.0 + minutes * 60.0 + seconds)
}

pub fn parse_volume_detect(line: &str) -> Option<VolumeDetectInfo> {
  let (_, after_prefix) = line.split_once("volumedetect_")?;
  let end_digits = after_prefix
    .find(|c: char| !c.is_ascii_digit())
    .unwrap_or(after_prefix.len());
  if end_digits == 0 {
    return None;
  }
  let track_index: usize = after_prefix[..end_digits].parse().ok()?;

  let (volume_type, rest) =
    if let Some((_, s)) = line.split_once("mean_volume:") {
      (VolumeType::Mean, s)
    } else {
      let (_, s) = line.split_once("max_volume:")?;
      (VolumeType::Max, s)
    };

  let volume_db: f32 = rest.split_whitespace().next()?.parse().ok()?;
  Some(VolumeDetectInfo {
    track_index,
    volume_type,
    volume_db,
  })
}

#[derive(Debug, Clone, Default)]
pub struct ProgressInfo {
  pub out_time_us: Option<i64>,
  pub out_time: Option<Arc<str>>,
  pub speed: Option<Arc<str>>,
}

impl ProgressInfo {
  pub fn parse_line(&mut self, line: &str) -> bool {
    let line = line.trim();
    if let Some(val) = line.strip_prefix("out_time_us=") {
      if let Ok(us) = val.trim().parse::<i64>() {
        self.out_time_us = Some(us);
      }
      false
    } else if let Some(val) = line.strip_prefix("out_time=") {
      let trimmed = val.trim();
      let formatted_time = trimmed.split_once('.').map_or(trimmed, |(t, _)| t);
      self.out_time = Some(Arc::from(formatted_time));
      false
    } else if let Some(val) = line.strip_prefix("speed=") {
      self.speed = Some(Arc::from(val.trim()));
      false
    } else {
      line.starts_with("progress=")
    }
  }
}
