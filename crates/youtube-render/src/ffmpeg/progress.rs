use std::sync::Arc;

#[cfg(test)]
#[path = "progress_test.rs"]
mod progress_test;

#[derive(Debug, Clone, Copy)]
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ebur128MetricKind {
  IntegratedLufs,
  TruePeakDb,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ebur128Metric {
  pub track_index: usize,
  pub kind: Ebur128MetricKind,
  pub value: f32,
}

#[derive(Debug, Default)]
pub struct Ebur128Parser {
  current_track: Option<usize>,
  in_true_peak: bool,
}

fn parse_db_token(rest: &str) -> Option<f32> {
  let val: f32 = rest.split_whitespace().next()?.parse().ok()?;
  (!val.is_nan()).then_some(val)
}

impl Ebur128Parser {
  pub fn parse_line(&mut self, line: &str) -> Option<Ebur128Metric> {
    if let Some((_, after_prefix)) = line.split_once("ebur128_") {
      if line.contains("Summary:") {
        let end_digits = after_prefix
          .find(|c: char| !c.is_ascii_digit())
          .unwrap_or(after_prefix.len());
        if end_digits > 0 {
          if let Ok(idx) = after_prefix[..end_digits].parse::<usize>() {
            self.current_track = Some(idx);
            self.in_true_peak = false;
            return None;
          }
        }
      }
    }

    let track_index = self.current_track?;
    let trimmed = line.trim();
    let body = trimmed
      .strip_prefix('[')
      .and_then(|s| s.split_once(']'))
      .map_or(trimmed, |(_, rest)| rest.trim());

    if body == "True peak:" {
      self.in_true_peak = true;
      return None;
    }
    if matches!(
      body,
      "Integrated loudness:" | "Loudness range:" | "Sample peak:"
    ) {
      self.in_true_peak = false;
      return None;
    }

    if let Some(rest) = body.strip_prefix("I:") {
      return parse_db_token(rest).map(|value| Ebur128Metric {
        track_index,
        kind: Ebur128MetricKind::IntegratedLufs,
        value,
      });
    }

    if self.in_true_peak {
      if let Some(rest) = body.strip_prefix("Peak:") {
        self.in_true_peak = false;
        return parse_db_token(rest).map(|value| Ebur128Metric {
          track_index,
          kind: Ebur128MetricKind::TruePeakDb,
          value,
        });
      }
    }

    if trimmed.starts_with('[') && !line.contains("ebur128_") {
      self.current_track = None;
      self.in_true_peak = false;
    }

    None
  }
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
      if !trimmed.is_empty() && trimmed != "N/A" {
        let formatted_time =
          trimmed.split_once('.').map_or(trimmed, |(t, _)| t);
        self.out_time = Some(Arc::from(formatted_time));
      }
      false
    } else if let Some(val) = line.strip_prefix("speed=") {
      let trimmed = val.trim();
      if !trimmed.is_empty() && trimmed != "N/A" {
        self.speed = Some(Arc::from(trimmed));
      }
      false
    } else {
      line.starts_with("progress=")
    }
  }
}
