use super::{
  extract_loudnorm_val, parse_duration, Ebur128Metric, Ebur128MetricKind,
  Ebur128Parser, ProgressInfo,
};

#[test]
fn test_parse_duration() {
  assert_eq!(
    parse_duration("  Duration: 00:01:23.45, start: 0.000000"),
    Some(83.45)
  );
  assert_eq!(parse_duration("Duration: 02:00:00.00"), Some(7200.0));
  assert_eq!(parse_duration("random line with no duration"), None);
}

#[test]
fn test_parse_ebur128_summary_across_tracks() {
  let lines = [
    "[Parsed_ebur128_0 @ 0x123] Summary:",
    "  Integrated loudness:",
    "    I:         -24.3 LUFS",
    "    Threshold: -34.7 LUFS",
    "  Loudness range:",
    "    LRA:         6.5 LU",
    "    Threshold: -44.6 LUFS",
    "  True peak:",
    "    Peak:       -5.9 dBFS",
    "[Parsed_ebur128_1 @ 0x456] Summary:",
    "  Integrated loudness:",
    "    I:         -70.0 LUFS",
    "    Threshold:   0.0 LUFS",
    "  True peak:",
    "    Peak:      -inf dBFS",
    "[Parsed_ebur128_2 @ 0x789] Summary:",
    "[Parsed_ebur128_2 @ 0x789]   Integrated loudness:",
    "[Parsed_ebur128_2 @ 0x789]     I:         -18.4 LUFS",
    "[Parsed_ebur128_2 @ 0x789]   Sample peak:",
    "[Parsed_ebur128_2 @ 0x789]     Peak:       -2.0 dBFS",
    "[Parsed_ebur128_2 @ 0x789]   True peak:",
    "[Parsed_ebur128_2 @ 0x789]     Peak:       -1.3 dBFS",
  ];

  let mut parser = Ebur128Parser::default();
  let parsed: Vec<_> =
    lines.iter().filter_map(|l| parser.parse_line(l)).collect();

  assert_eq!(
    parsed,
    [
      Ebur128Metric {
        track_index: 0,
        kind: Ebur128MetricKind::IntegratedLufs,
        value: -24.3,
      },
      Ebur128Metric {
        track_index: 0,
        kind: Ebur128MetricKind::TruePeakDb,
        value: -5.9,
      },
      Ebur128Metric {
        track_index: 1,
        kind: Ebur128MetricKind::IntegratedLufs,
        value: -70.0,
      },
      Ebur128Metric {
        track_index: 1,
        kind: Ebur128MetricKind::TruePeakDb,
        value: f32::NEG_INFINITY,
      },
      Ebur128Metric {
        track_index: 2,
        kind: Ebur128MetricKind::IntegratedLufs,
        value: -18.4,
      },
      Ebur128Metric {
        track_index: 2,
        kind: Ebur128MetricKind::TruePeakDb,
        value: -1.3,
      },
    ]
  );
}

#[test]
fn test_extract_loudnorm_val() {
  assert_eq!(
    extract_loudnorm_val(
      "[Parsed_loudnorm_0 @ 0x55d3e0] \t\"input_i\" : \"-14.84\",",
      "\"input_i\""
    ),
    Some(-14.84)
  );
  assert_eq!(
    extract_loudnorm_val("  \"input_lra\" : \"4.40\",", "\"input_lra\""),
    Some(4.40)
  );
  assert_eq!(
    extract_loudnorm_val("\"target_offset\" : \"0.84\"", "\"target_offset\""),
    Some(0.84)
  );
  assert_eq!(
    extract_loudnorm_val(
      "[Parsed_loudnorm_0] \"input_tp\" : \"-2.00\"",
      "\"input_tp\""
    ),
    Some(-2.00)
  );
  assert_eq!(extract_loudnorm_val("random line", "\"input_i\""), None);
}

#[test]
fn test_progress_info_parsing() {
  let mut info = ProgressInfo::default();

  // First block
  assert!(!info.parse_line("frame=150"));
  assert!(!info.parse_line("out_time_us=5000000"));
  assert!(!info.parse_line("out_time=00:00:05.000000"));
  assert!(!info.parse_line("speed= 310x"));
  assert!(info.parse_line("progress=continue"));

  assert_eq!(info.out_time_us, Some(5000000));
  assert_eq!(info.out_time.as_deref(), Some("00:00:05"));
  assert_eq!(info.speed.as_deref(), Some("310x"));

  // Second block updates values
  assert!(!info.parse_line("out_time_us=10000000"));
  assert!(!info.parse_line("out_time=00:00:10.000000"));
  assert!(!info.parse_line("speed= 250x"));
  assert!(info.parse_line("progress=continue"));

  assert_eq!(info.out_time_us, Some(10000000));
  assert_eq!(info.out_time.as_deref(), Some("00:00:10"));
  assert_eq!(info.speed.as_deref(), Some("250x"));

  // N/A or missing keys preserve the last real values
  assert!(!info.parse_line("out_time_us=N/A"));
  assert!(!info.parse_line("out_time=N/A"));
  assert!(!info.parse_line("speed=N/A"));
  assert!(info.parse_line("progress=continue"));
  assert_eq!(info.out_time_us, Some(10000000));
  assert_eq!(info.out_time.as_deref(), Some("00:00:10"));
  assert_eq!(info.speed.as_deref(), Some("250x"));

  assert!(!info.parse_line("out_time_us=15000000"));
  assert!(info.parse_line("progress=end"));
  assert_eq!(info.out_time_us, Some(15000000));
  assert_eq!(info.out_time.as_deref(), Some("00:00:10"));
}
