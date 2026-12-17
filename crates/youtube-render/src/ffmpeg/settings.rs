use std::{collections::BTreeMap, fmt::Write as _, sync::Arc};

use anyhow::{anyhow, Result};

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
        } else if let Some(n) =
          name.strip_prefix("track.").and_then(|s| s.parse().ok())
        {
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
          single_track = val == "true";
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

    Ok(Self {
      single_track,
      tracks,
    })
  }
}

#[derive(Debug, Clone)]
pub struct RenderSettings {
  pub audio: AudioSettings,
  pub ffmpeg_path: Arc<str>,
}
