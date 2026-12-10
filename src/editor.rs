use crate::{
    media::{Export, Media, OutputOptions},
    timecode::Timecode,
};
use std::path::{Component, Path, PathBuf};

pub const PRESET_HEIGHTS: [u32; 4] = [480, 720, 1080, 2160];
pub const CUSTOM_RESOLUTION: usize = PRESET_HEIGHTS.len() + 1;

pub struct Selection {
    pub media: Media,
    pub start: Timecode,
    pub end: Timecode,
    pub cursor: Timecode,
    pub invalid_time: [bool; 2],
    pub options: OutputOptions,
    pub resolution_choice: usize,
    pub custom: Option<(u32, u32)>,
    pub last_custom: (u32, u32),
    pub bitrate: Option<u32>,
    pub filename: String,
    pub automatic_name: bool,
    pub directory: PathBuf,
}

impl Selection {
    pub fn new(media: Media) -> Self {
        let directory = media
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_owned();
        let end = media.duration;
        let dimensions =
            resolution(media.display_ratio, media.height.max(2), false).unwrap_or((640, 360));
        let mut selection = Self {
            media,
            start: Timecode(0),
            end,
            cursor: Timecode(0),
            invalid_time: [false; 2],
            options: OutputOptions::default(),
            resolution_choice: 0,
            custom: Some(dimensions),
            last_custom: dimensions,
            bitrate: Some(4000),
            filename: String::new(),
            automatic_name: true,
            directory,
        };
        selection.update_filename();
        selection
    }

    pub fn valid_time(&self, marker: usize, time: Timecode) -> bool {
        if marker == 0 {
            time.0 < self.end.0
        } else {
            time.0 > self.start.0 && time.0 <= self.media.duration.0
        }
    }

    pub fn set_marker(&mut self, marker: usize, time: Timecode) {
        self.invalid_time[marker] = false;
        if marker == 0 {
            self.start = time;
        } else {
            self.end = time;
        }
        self.cursor = time;
        self.update_filename();
    }

    pub fn update_filename(&mut self) {
        if self.automatic_name {
            let stem = self
                .media
                .path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .replace('.', "_");
            self.filename = format!(
                "{stem}_{}_{}",
                self.start.filename_time(),
                self.end.filename_time()
            );
            let extension = self.options.container.extension(&self.media.path);
            if !extension.is_empty() {
                self.filename.push('.');
                self.filename.push_str(extension);
            }
        }
    }

    pub fn preset(&self, index: usize) -> Option<(u32, u32)> {
        PRESET_HEIGHTS
            .get(index)
            .and_then(|height| resolution(self.media.display_ratio, *height, false))
    }

    pub fn export(&self, target_bitrate: bool) -> Result<Export, String> {
        if self.invalid_time.iter().any(|value| *value) {
            return Err("Correct the marker times before exporting.".into());
        }
        let name = Path::new(&self.filename);
        if !matches!(name.components().next(), Some(Component::Normal(value)) if value == name.as_os_str())
            || self.filename.trim().is_empty()
            || self
                .filename
                .chars()
                .any(|ch| ch.is_control() || "<>:\"/\\|?*".contains(ch))
        {
            return Err("Enter a valid filename. Use Choose Folder to change the location.".into());
        }
        let mut options = self.options;
        if options.reencode {
            options.resolution = match self.resolution_choice {
                0 => None,
                CUSTOM_RESOLUTION => Some(
                    self.custom
                        .ok_or("Enter valid custom dimensions between 2 and 16384 pixels.")?,
                ),
                preset => Some(
                    self.preset(preset - 1)
                        .ok_or("This resolution cannot preserve the source aspect ratio.")?,
                ),
            };
            if target_bitrate {
                options.bitrate = Some(
                    self.bitrate
                        .ok_or("Enter a video bitrate between 1 and 200000 kb/s.")?,
                );
            }
        }
        let job = Export {
            source: self.media.path.clone(),
            destination: self.directory.join(name),
            start: self.start,
            end: self.end,
            duration: self.media.duration,
            options,
        };
        job.validate(&self.media)?;
        Ok(job)
    }
}

pub fn resolution(ratio: (u64, u64), value: u32, by_width: bool) -> Option<(u32, u32)> {
    if !(2..=16_384).contains(&value) || ratio.0 == 0 || ratio.1 == 0 {
        return None;
    }
    let fixed = value.next_multiple_of(2);
    let (numerator, denominator) = if by_width { (ratio.1, ratio.0) } else { ratio };
    let numerator = u128::from(fixed) * u128::from(numerator);
    let denominator = u128::from(denominator);
    // Round the calculated dimension to the nearest even pixel for subsampled codecs.
    let fitted = ((numerator + denominator) / (2 * denominator) * 2).max(2);
    let fitted = u32::try_from(fitted)
        .ok()
        .filter(|value| *value <= 16_384)?;
    Some(if by_width {
        (fixed, fitted)
    } else {
        (fitted, fixed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Container;

    #[test]
    fn filename_uses_total_minutes_and_one_extension_dot() {
        let mut selection = Selection::new(Media {
            path: PathBuf::from("holiday.final.mp4"),
            duration: Timecode(7_262_345),
            width: 1920,
            height: 1080,
            display_ratio: (16, 9),
            video_codec: "h264".into(),
            audio_codecs: Vec::new(),
        });
        assert_eq!(selection.filename, "holiday_final_00-00_121-02.mp4");
        selection.set_marker(0, Timecode(3_662_999));
        selection.options.container = Container::Mkv;
        selection.update_filename();
        assert_eq!(selection.filename, "holiday_final_61-02_121-02.mkv");
        selection.automatic_name = false;
        selection.filename = "my cut.mkv".into();
        selection.set_marker(1, Timecode(4_000_000));
        assert_eq!(selection.filename, "my cut.mkv");
    }

    #[test]
    fn resolution_follows_either_dimension_and_the_display_aspect() {
        assert_eq!(resolution((16, 9), 1080, false), Some((1920, 1080)));
        assert_eq!(resolution((16, 9), 853, true), Some((854, 480)));
        assert_eq!(resolution((9, 16), 720, true), Some((720, 1280)));
        assert_eq!(
            resolution((720 * 16, 576 * 15), 720, false),
            Some((960, 720))
        );
        assert_eq!(resolution((0, 9), 1080, false), None);
        assert_eq!(resolution((16, 9), 16_384, false), None);
    }
}
