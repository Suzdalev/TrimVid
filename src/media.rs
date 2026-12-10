use crate::timecode::Timecode;
use serde::Deserialize;
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
pub struct Tools(pub Option<PathBuf>);

impl Tools {
    fn command(&self, name: &str) -> Command {
        let executable = format!("{name}{}", env::consts::EXE_SUFFIX);
        let folder = self.0.clone().or_else(|| {
            let current = env::current_exe().ok()?;
            let folder = current.parent()?;
            folder
                .join(&executable)
                .is_file()
                .then(|| folder.to_owned())
        });
        let mut command = Command::new(
            folder.map_or_else(|| PathBuf::from(&executable), |path| path.join(&executable)),
        );
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command.stdin(Stdio::null());
        command
    }
}

pub struct Media {
    pub path: PathBuf,
    pub duration: Timecode,
    pub width: u32,
    pub height: u32,
    pub display_ratio: (u64, u64),
    pub video_codec: String,
    pub audio_codecs: Vec<String>,
}

#[derive(Deserialize)]
struct Probe {
    format: ProbeFormat,
    streams: Vec<ProbeStream>,
}

#[derive(Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
}

#[derive(Deserialize)]
struct ProbeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    sample_aspect_ratio: Option<String>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    disposition: Option<Disposition>,
}

#[derive(Deserialize)]
struct Disposition {
    attached_pic: u8,
}

#[derive(Deserialize)]
struct SideData {
    rotation: Option<f64>,
}

fn tool_start_error(name: &str, error: std::io::Error) -> String {
    format!("Could not start {name}: {error}. Set the FFmpeg folder in Settings or add it to PATH.")
}

pub fn probe(tools: &Tools, path: PathBuf) -> Result<Media, String> {
    let output = tools
        .command("ffprobe")
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(&path)
        .output()
        .map_err(|error| tool_start_error("ffprobe", error))?;
    if !output.status.success() {
        return Err(format!(
            "Could not open video: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let probe: Probe = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Could not read video information: {error}"))?;
    let duration = probe
        .format
        .duration
        .as_deref()
        .and_then(Timecode::from_seconds)
        .filter(|duration| duration.0 > 0)
        .ok_or("This file has no usable duration.")?;
    let video = probe
        .streams
        .iter()
        .find(|stream| {
            stream.codec_type.as_deref() == Some("video")
                && !stream
                    .disposition
                    .as_ref()
                    .is_some_and(|disposition| disposition.attached_pic != 0)
        })
        .ok_or("This file has no video stream.")?;
    let audio_codecs = probe
        .streams
        .iter()
        .filter(|stream| stream.codec_type.as_deref() == Some("audio"))
        .map(|stream| stream.codec_name.clone().unwrap_or_default())
        .collect();
    let (mut width, mut height) = (
        video.width.unwrap_or_default(),
        video.height.unwrap_or_default(),
    );
    let (sar_width, sar_height) = video
        .sample_aspect_ratio
        .as_deref()
        .and_then(|value| value.split_once(':'))
        .and_then(|(width, height)| Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?)))
        .filter(|&(width, height)| width > 0 && height > 0)
        .unwrap_or((1, 1));
    let mut display_ratio = (
        u64::from(width) * u64::from(sar_width),
        u64::from(height) * u64::from(sar_height),
    );
    if video
        .side_data_list
        .iter()
        .filter_map(|data| data.rotation)
        .any(|rotation| (rotation.rem_euclid(180.0) - 90.0).abs() < 0.5)
    {
        std::mem::swap(&mut width, &mut height);
        display_ratio = (display_ratio.1, display_ratio.0);
    }
    Ok(Media {
        path,
        duration,
        width,
        height,
        display_ratio,
        video_codec: video.codec_name.clone().unwrap_or_default(),
        audio_codecs,
    })
}

pub fn preview(tools: &Tools, path: &Path, time: Timecode) -> Result<image::RgbaImage, String> {
    for offset in [0, 50, 250, 1000] {
        let seek = Timecode(time.0.saturating_sub(offset));
        let output = tools.command("ffmpeg").args(["-v", "error", "-nostdin", "-ss", &seek.seconds(), "-i"])
            .arg(path).args(["-map", "0:V:0", "-an", "-frames:v", "1", "-vf",
                "scale=w='min(800,iw)':h='min(450,ih)':force_original_aspect_ratio=decrease,setsar=1",
                "-c:v", "png", "-threads:v", "1", "-f", "image2pipe", "pipe:1"])
            .output().map_err(|error| tool_start_error("ffmpeg", error))?;
        if !output.status.success() {
            return Err(format!(
                "Preview unavailable: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        if !output.stdout.is_empty() {
            return image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
                .map(|frame| frame.into_rgba8())
                .map_err(|error| format!("Could not read preview frame: {error}"));
        }
    }
    Err("No preview frame at this position.".into())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Container {
    #[default]
    Source,
    Mp4,
    Mkv,
    Webm,
    Mov,
}

impl Container {
    pub const ALL: [Self; 5] = [Self::Source, Self::Mp4, Self::Mkv, Self::Webm, Self::Mov];

    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Same as source",
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Webm => "WebM",
            Self::Mov => "MOV",
        }
    }

    pub fn extension(self, source: &Path) -> &str {
        match self {
            Self::Source => source
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default(),
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Mov => "mov",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Codec {
    #[default]
    H264,
    H265,
    Vp9,
}

impl Codec {
    pub const ALL: [Self; 3] = [Self::H264, Self::H265, Self::Vp9];

    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265 (HEVC)",
            Self::Vp9 => "VP9",
        }
    }

    fn encoder(self) -> &'static str {
        match self {
            Self::H264 => "libx264",
            Self::H265 => "libx265",
            Self::Vp9 => "libvpx-vp9",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Audio {
    Copy,
    #[default]
    Encode,
    None,
}

#[derive(Clone, Copy, Default)]
pub struct OutputOptions {
    pub container: Container,
    pub reencode: bool,
    pub codec: Codec,
    pub resolution: Option<(u32, u32)>,
    pub bitrate: Option<u32>,
    pub audio: Audio,
}

pub struct Export {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub start: Timecode,
    pub end: Timecode,
    pub duration: Timecode,
    pub options: OutputOptions,
}

impl Export {
    pub fn validate(&self, media: &Media) -> Result<(), String> {
        let extension = self.options.container.extension(&self.source);
        if extension.is_empty() {
            return Err("Choose an output container for this source file.".into());
        }
        if !self
            .destination
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(extension))
        {
            return Err(format!("The output filename must end in .{extension}."));
        }
        if self.start.0 >= self.end.0 || self.end.0 > self.duration.0 {
            return Err("Choose a Start before End, within the video duration.".into());
        }
        let exists = self
            .destination
            .try_exists()
            .map_err(|error| format!("Could not check output file: {error}"))?;
        if exists {
            return Err("The output file already exists. Choose another name or folder.".into());
        }
        if extension.eq_ignore_ascii_case("webm") {
            let video_ok = if self.options.reencode {
                self.options.codec == Codec::Vp9
            } else {
                matches!(media.video_codec.as_str(), "vp8" | "vp9" | "av1")
            };
            if !video_ok {
                return Err(
                    "WebM requires VP8, VP9 or AV1 video. Choose VP9 or another container.".into(),
                );
            }
            let copies_audio = !self.options.reencode || self.options.audio == Audio::Copy;
            if copies_audio
                && media
                    .audio_codecs
                    .iter()
                    .any(|codec| !matches!(codec.as_str(), "opus" | "vorbis"))
            {
                return Err("WebM requires Opus or Vorbis audio. Encode the audio or choose another container.".into());
            }
        }
        Ok(())
    }

    fn command(&self, tools: &Tools, temporary: &Path) -> Command {
        let mut command = tools.command("ffmpeg");
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-nostats",
            "-progress",
            "pipe:1",
            "-y",
        ]);
        if self.start.0 > 0 {
            command.args(["-ss", &self.start.seconds()]);
        }
        command.arg("-i").arg(&self.source);
        if self.start.0 > 0 || self.end != self.duration {
            command.args(["-t", &Timecode(self.end.0 - self.start.0).seconds()]);
        }
        if self.options.reencode {
            command.args(["-map", "0:V:0", "-c:v", self.options.codec.encoder()]);
            if let Some((width, height)) = self.options.resolution {
                command.args(["-vf", &format!("scale=w={width}:h={height}")]);
            }
            if let Some(kbps) = self.options.bitrate {
                command.args(["-b:v", &format!("{kbps}k")]);
            } else {
                let quality = match self.options.codec {
                    Codec::H264 => "20",
                    Codec::H265 => "24",
                    Codec::Vp9 => "31",
                };
                command.args(["-crf", quality]);
                if self.options.codec == Codec::Vp9 {
                    command.args(["-b:v", "0"]);
                }
            }
            if self.options.audio != Audio::None {
                let audio = match self.options.audio {
                    Audio::Copy => "copy",
                    _ if self
                        .options
                        .container
                        .extension(&self.source)
                        .eq_ignore_ascii_case("webm") =>
                    {
                        "libopus"
                    }
                    _ => "aac",
                };
                command.args(["-map", "0:a?", "-c:a", audio]);
            }
        } else {
            command.args(["-map", "0", "-c", "copy"]);
        }
        command.arg(temporary);
        command
    }
}

#[derive(Default)]
pub struct ExportProgress {
    pub cancel: AtomicBool,
    pub millis: AtomicU64,
}

pub fn export(tools: &Tools, job: &Export, progress: &Arc<ExportProgress>) -> Result<bool, String> {
    let folder = job.destination.parent().ok_or("Invalid output folder.")?;
    let suffix = format!(".{}", job.options.container.extension(&job.source));
    let temporary = tempfile::Builder::new()
        .prefix(".trimvid-")
        .suffix(&suffix)
        .tempfile_in(folder)
        .map_err(|error| format!("Could not create output in this folder: {error}"))?
        .into_temp_path();
    let mut stderr = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut child = job
        .command(tools, &temporary)
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            stderr.try_clone().map_err(|error| error.to_string())?,
        ))
        .spawn()
        .map_err(|error| tool_start_error("ffmpeg", error))?;
    let stdout = child.stdout.take().expect("FFmpeg stdout is piped");
    let shared = Arc::clone(progress);
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(time) = line
                .strip_prefix("out_time_us=")
                .and_then(|value| value.parse::<u64>().ok())
            {
                shared.millis.store(time / 1000, Ordering::Relaxed);
            }
        }
    });
    let status = loop {
        if progress.cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Ok(false);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(format!("Could not wait for FFmpeg: {error}"));
            }
        }
    };
    let _ = reader.join();
    if progress.cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }
    if !status.success()
        || File::open(&temporary)
            .and_then(|file| file.metadata())
            .map_or(true, |data| data.len() == 0)
    {
        let size = stderr.metadata().map_or(0, |data| data.len());
        let _ = stderr.seek(SeekFrom::Start(size.saturating_sub(4096)));
        let mut tail = Vec::new();
        let _ = stderr.read_to_end(&mut tail);
        let detail = String::from_utf8_lossy(&tail);
        return Err(format!(
            "FFmpeg produced no usable output ({status}). {}",
            detail.trim()
        ));
    }
    temporary
        .persist_noclobber(&job.destination)
        .map_err(|error| format!("Could not save output: {error}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an FFmpeg build with libx264"]
    fn trims_and_converts_real_video() {
        let tools = Tools(env::var_os("TRIMVID_FFMPEG_FOLDER").map(PathBuf::from));
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("sample clip.mp4");
        let fixture = tools
            .command("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440",
                "-t",
                "3",
                "-c:v",
                "libx264",
                "-g",
                "25",
                "-c:a",
                "aac",
            ])
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            fixture.status.success(),
            "{}",
            String::from_utf8_lossy(&fixture.stderr)
        );

        let input = probe(&tools, source.clone()).unwrap();
        assert_eq!(input.duration, Timecode(3000));
        assert_eq!(
            preview(&tools, &source, Timecode(2999))
                .unwrap()
                .dimensions(),
            (640, 360)
        );
        let mut job = Export {
            source,
            destination: folder.path().join("copy.mp4"),
            start: Timecode(1000),
            end: Timecode(2400),
            duration: input.duration,
            options: OutputOptions::default(),
        };
        let progress = Arc::new(ExportProgress::default());
        job.validate(&input).unwrap();
        assert!(export(&tools, &job, &progress).unwrap());
        let copied = probe(&tools, job.destination.clone()).unwrap();
        assert_eq!(copied.video_codec, input.video_codec);
        assert_eq!(copied.audio_codecs, input.audio_codecs);
        assert!(copied.duration.0 < input.duration.0);
        assert!(job.validate(&input).is_err());
        let original = std::fs::read(&job.destination).unwrap();
        assert!(export(&tools, &job, &progress).is_err());
        assert_eq!(std::fs::read(&job.destination).unwrap(), original);

        job.destination = folder.path().join("converted.mkv");
        job.start = Timecode(520);
        job.end = Timecode(1720);
        job.options = OutputOptions {
            reencode: true,
            container: Container::Mkv,
            resolution: Some((854, 480)),
            bitrate: Some(800),
            audio: Audio::None,
            ..Default::default()
        };
        job.validate(&input).unwrap();
        assert!(export(&tools, &job, &progress).unwrap());
        let encoded = probe(&tools, job.destination.clone()).unwrap();
        assert_eq!(encoded.width, 854);
        assert_eq!(encoded.height, 480);
        assert_eq!(
            encoded.display_ratio.0 * input.display_ratio.1,
            input.display_ratio.0 * encoded.display_ratio.1
        );
        assert!(encoded.audio_codecs.is_empty());
        assert!(
            encoded.duration.0.abs_diff(1200) <= 40,
            "{:?}",
            encoded.duration
        );

        job.destination = folder.path().join("cancelled.mkv");
        progress.cancel.store(true, Ordering::Relaxed);
        assert!(!export(&tools, &job, &progress).unwrap());
        assert!(!job.destination.exists());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 3);
    }
}
