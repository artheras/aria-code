#![allow(dead_code)]

//! Video probing, non-overwriting FFmpeg argument builders, and scene-cut parsing.
//!
//! Ported from `go/runtime/media_video.go`. Enforces workspace/home path
//! confinement, `-n` non-overwriting FFmpeg flags, and structured `ffprobe`
//! JSON parsing.

use std::env;
use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoStream {
    pub codec_type: String,
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoProbe {
    pub streams: Vec<VideoStream>,
    pub duration_seconds: f64,
    pub size_bytes: u64,
}

impl VideoProbe {
    pub fn video_dimensions(&self) -> Option<(u32, u32)> {
        self.streams
            .iter()
            .find(|s| s.codec_type == "video" && s.width > 0 && s.height > 0)
            .map(|s| (s.width, s.height))
    }

    pub fn has_audio(&self) -> bool {
        self.streams.iter().any(|s| s.codec_type == "audio")
    }
}

/// Parses `ffprobe -v error -show_entries ... -of json` output.
pub fn parse_ffprobe_json(raw_json: &str) -> Result<VideoProbe, String> {
    let val: Value =
        serde_json::from_str(raw_json).map_err(|_| "ffprobe returned invalid JSON".to_string())?;
    let mut streams = Vec::new();
    if let Some(arr) = val.get("streams").and_then(Value::as_array) {
        for s in arr {
            streams.push(VideoStream {
                codec_type: s
                    .get("codec_type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                codec_name: s
                    .get("codec_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                width: s.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                height: s.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                frame_rate: s
                    .get("r_frame_rate")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    let fmt = val.get("format");
    let duration_seconds = fmt
        .and_then(|f| f.get("duration"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let size_bytes = fmt
        .and_then(|f| f.get("size"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    Ok(VideoProbe {
        streams,
        duration_seconds,
        size_bytes,
    })
}

pub fn validate_trim_range(start: f64, end: f64) -> Result<(), String> {
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err("start and end are seconds with 0 <= start < end".to_string());
    }
    Ok(())
}

/// Builds non-overwriting FFmpeg arguments for trimming `[start, end]` seconds.
pub fn ffmpeg_trim_args(
    input: &Path,
    output: &Path,
    start: f64,
    end: f64,
) -> Result<Vec<String>, String> {
    validate_trim_range(start, end)?;
    Ok(vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-n".to_string(),
        "-ss".to_string(),
        start.to_string(),
        "-to".to_string(),
        end.to_string(),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        output.to_string_lossy().into_owned(),
    ])
}

/// Builds non-overwriting FFmpeg arguments for extracting a 16 kHz mono PCM WAV
/// suitable for `whisper.cpp`.
pub fn ffmpeg_extract_speech_args(input: &Path, wav_output: &Path) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-n".to_string(),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-vn".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        "16000".to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        wav_output.to_string_lossy().into_owned(),
    ]
}

/// Extracts `pts_time:<seconds>` markers from FFmpeg `showinfo` stderr output.
pub fn parse_scene_timestamps(stderr: &str) -> Vec<f64> {
    let mut out = Vec::new();
    for token in stderr.split_whitespace() {
        if let Some(rest) = token.strip_prefix("pts_time:") {
            if let Ok(t) = rest.parse::<f64>() {
                if t.is_finite() {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// Resolves a caller-supplied path that must lie under `workspace`, `$HOME`, or
/// optional `state_root`.
pub fn resolve_media_path(
    raw: &str,
    workspace: &Path,
    state_root: Option<&Path>,
    must_exist: bool,
) -> Result<PathBuf, String> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    resolve_media_path_with_home(raw, workspace, home.as_deref(), state_root, must_exist)
}

fn resolve_media_path_with_home(
    raw: &str,
    workspace: &Path,
    home: Option<&Path>,
    state_root: Option<&Path>,
    must_exist: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("a path is required".to_string());
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = home {
            home.join(rest)
        } else {
            PathBuf::from(trimmed)
        }
    } else {
        PathBuf::from(trimmed)
    };
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        workspace.join(expanded)
    };
    let check = if abs.exists() {
        abs.canonicalize().map_err(|e| e.to_string())?
    } else if must_exist {
        return Err(format!("file not found: {trimmed}"));
    } else if let Some(parent) = abs.parent() {
        let canon_parent = parent.canonicalize().map_err(|e| e.to_string())?;
        let name = abs
            .file_name()
            .ok_or_else(|| "invalid output file name".to_string())?;
        canon_parent.join(name)
    } else {
        abs
    };

    let mut bases = vec![workspace.to_path_buf()];
    if let Some(home) = home {
        bases.push(home.to_path_buf());
    }
    if let Some(state) = state_root {
        bases.push(state.to_path_buf());
    }
    for base in bases {
        if let Ok(canon_base) = base.canonicalize() {
            if check == canon_base || check.starts_with(&canon_base) {
                if must_exist && !check.is_file() {
                    return Err(format!("file not found: {trimmed}"));
                }
                return Ok(check);
            }
        }
    }
    Err("paths must be inside the server's working directory or your home directory".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_ffprobe_json_and_scene_timestamps() {
        let raw = r#"{
            "streams": [
                {"codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080, "r_frame_rate": "30/1"},
                {"codec_type": "audio", "codec_name": "aac"}
            ],
            "format": {"duration": "12.5", "size": "1048576"}
        }"#;
        let probe = parse_ffprobe_json(raw).expect("valid ffprobe");
        assert_eq!(probe.video_dimensions(), Some((1920, 1080)));
        assert!(probe.has_audio());
        assert!((probe.duration_seconds - 12.5).abs() < 1e-9);
        assert_eq!(probe.size_bytes, 1_048_576);

        let scenes = parse_scene_timestamps(
            "[Parsed_showinfo_1] n:0 pts:100 pts_time:1.25 pos:0\npts_time:4.50",
        );
        assert_eq!(scenes, vec![1.25, 4.50]);
    }

    #[test]
    fn validates_trim_range_and_preserves_no_overwrite() {
        assert!(ffmpeg_trim_args(Path::new("in.mp4"), Path::new("out.mp4"), 2.0, 1.0).is_err());
        let args = ffmpeg_trim_args(Path::new("in.mp4"), Path::new("out.mp4"), 1.0, 5.0).unwrap();
        assert!(args.contains(&"-n".to_string()));
    }

    #[test]
    fn confines_paths_to_the_explicit_roots() {
        // A runner's temporary directory can itself be inside the user's home.
        // Use isolated sibling roots instead of mutating the process environment.
        let fixture = tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let home = fixture.path().join("home");
        let state = fixture.path().join("state");
        let outside = fixture.path().join("outside");
        for dir in [&workspace, &home, &state, &outside] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("sample.mp4"), b"x").unwrap();
        }

        let resolve = |raw: &str| {
            resolve_media_path_with_home(raw, &workspace, Some(&home), Some(&state), true)
        };
        assert_eq!(
            resolve("sample.mp4").unwrap(),
            workspace.join("sample.mp4").canonicalize().unwrap()
        );
        assert_eq!(
            resolve("~/sample.mp4").unwrap(),
            home.join("sample.mp4").canonicalize().unwrap()
        );
        let state_file = state.join("sample.mp4");
        assert_eq!(
            resolve(state_file.to_str().unwrap()).unwrap(),
            state_file.canonicalize().unwrap()
        );
        let outside_file = outside.join("sample.mp4");
        let err = resolve(outside_file.to_str().unwrap()).unwrap_err();
        assert!(err.contains("inside the server's working directory"));
    }
}
