use std::{
  collections::{BTreeMap, HashSet},
  fmt::Write as _,
  sync::Arc,
};

use anyhow::{anyhow, bail, Result};

use crate::ffmpeg::preset::Preset;

#[cfg(test)]
#[path = "settings_test.rs"]
mod settings_test;

#[derive(Debug, Clone, PartialEq)]
pub struct TrackConfig {
  pub name: Arc<str>,
  pub index: usize,
  pub offset: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioSettings {
  pub single_track: bool,
  pub tracks: Vec<TrackConfig>,
}

#[derive(Default)]
struct PartialTrack<'a> {
  name: Option<&'a str>,
  index: Option<&'a str>,
  offset: Option<&'a str>,
}

pub fn validate_track_name(name: &str) -> std::result::Result<(), String> {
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

impl AudioSettings {
  pub fn from_preset(preset: &Preset) -> Self {
    let tracks = preset
      .tracks
      .iter()
      .map(|t| TrackConfig {
        name: Arc::from(t.name),
        index: t.index,
        offset: t.default_offset,
      })
      .collect();
    Self {
      single_track: false,
      tracks,
    }
  }

  pub fn validate(&self) -> Result<()> {
    if !self.single_track && self.tracks.is_empty() {
      bail!(
        "multi-track mode requires at least one audio track (use --single-track or configure tracks)"
      );
    }

    let mut seen_names = HashSet::with_capacity(self.tracks.len());
    let mut seen_indices = HashSet::with_capacity(self.tracks.len());
    for track in &self.tracks {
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

  pub fn to_ini(&self) -> String {
    let mut out = String::new();
    out.push_str("[audio]\n");
    let _ = writeln!(out, "single_track = {}", self.single_track);
    out.push('\n');
    for (i, track) in self.tracks.iter().enumerate() {
      let _ = writeln!(out, "[track.{}]", i);
      let _ = writeln!(out, "name = {}", track.name);
      let _ = writeln!(out, "index = {}", track.index);
      let _ = writeln!(out, "offset = {:.1}", track.offset);
      out.push('\n');
    }
    out
  }

  pub fn from_ini(content: &str) -> Result<Self> {
    enum Section {
      Audio,
      Track(usize),
      Other,
    }

    let mut section = Section::Other;
    let mut single_track = false;
    let mut raw_tracks = BTreeMap::<usize, PartialTrack<'_>>::new();

    for line in content.lines() {
      let line = line.trim();
      if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
        continue;
      }

      if let Some(name) =
        line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
      {
        let name = name.trim();
        section = if name == "audio" {
          Section::Audio
        } else if let Some(rest) = name.strip_prefix("track.") {
          let n = rest
            .parse()
            .map_err(|_| anyhow!("invalid track section '[{}]'", name))?;
          Section::Track(n)
        } else {
          Section::Other
        };
        continue;
      }

      let Some((key, val)) = line.split_once('=') else {
        continue;
      };
      let (key, val) = (key.trim(), val.trim());

      match section {
        Section::Audio if key == "single_track" => {
          single_track = match val {
            "true" => true,
            "false" => false,
            _ => bail!("invalid boolean '{}' for 'single_track'", val),
          };
        }
        Section::Track(n) => {
          let entry = raw_tracks.entry(n).or_default();
          match key {
            "name" => entry.name = Some(val),
            "index" => entry.index = Some(val),
            "offset" => entry.offset = Some(val),
            _ => {}
          }
        }
        _ => {}
      }
    }

    let mut tracks = Vec::with_capacity(raw_tracks.len());
    for i in 0..raw_tracks.len() {
      let raw = raw_tracks.get(&i).ok_or_else(|| {
        anyhow!(
          "missing [track.{}] section (track indices must be sequential starting at 0)",
          i
        )
      })?;

      let name = raw
        .name
        .ok_or_else(|| anyhow!("track section track.{} missing 'name'", i))?;
      let index_str = raw
        .index
        .ok_or_else(|| anyhow!("track section track.{} missing 'index'", i))?;
      let offset_str = raw
        .offset
        .ok_or_else(|| anyhow!("track section track.{} missing 'offset'", i))?;

      let index = index_str.parse::<usize>().map_err(|_| {
        anyhow!("invalid index: '{}' in section track.{}", index_str, i)
      })?;
      let offset = offset_str.parse::<f32>().map_err(|_| {
        anyhow!("invalid offset: '{}' in section track.{}", offset_str, i)
      })?;

      tracks.push(TrackConfig {
        name: Arc::from(name),
        index,
        offset,
      });
    }

    let settings = Self {
      single_track,
      tracks,
    };
    settings.validate()?;
    Ok(settings)
  }
}

#[derive(Debug, Clone)]
pub struct RenderSettings {
  pub audio: AudioSettings,
  pub ffmpeg_path: String,
}
