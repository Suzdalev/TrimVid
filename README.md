# TrimVid

TrimVid is a native Windows desktop app for trimming and converting local video files with FFmpeg. It uses Win32 controls and GDI for the preview and timeline. Its interface is in English.

## Run from source

1. Install the current stable [Rust toolchain](https://rustup.rs/). The standard Windows MSVC toolchain requires the Visual Studio C++ build tools.
2. Get a [Windows build of FFmpeg](https://ffmpeg.org/download.html#build-windows) with `ffmpeg.exe`, `ffprobe.exe`, `libx264`, `libx265`, `libvpx-vp9` and `libopus`. Put both executables on `PATH`, next to `trimvid.exe`, or select their `bin` folder under **Settings** in TrimVid.
3. Run `cargo run --release --locked` from the repository. The resulting Windows executable is `target/release/trimvid.exe`.

## Trim or convert a video

1. Select **Open Video**, or drop a local video onto the window.
2. Drag the **Start** and **End** handles or edit the marker group. Absolute seconds are on the upper row and hours, minutes, seconds and milliseconds are on the lower row (`hh:mm:ss.ms`). Click the timeline to see a frame at that position. **Show Preview** in Settings controls the preview panel.
3. Leave **Stream Copy** selected for a quick cut with the source codecs. Copying can start at an earlier keyframe. Choose **Re-encode** for a frame-accurate video cut or to change the video codec, resolution, or quality. Re-encoding exports the main video stream and, when enabled, all audio tracks. Some source streams may be incompatible with the selected output container.
4. Resolution presets show pixel dimensions. Set **Resolution** to **Custom** and edit width or height. TrimVid fills in the other dimension based on the source display aspect ratio and rounds dimensions to even pixels for encoder compatibility.
5. Check the output folder and filename, then select **Start Processing**. The automatic name uses total minutes and whole seconds for each marker, for example `holiday_61-02_61-45.mp4`. Editing the filename manually keeps it fixed until **Reset to Automatic Name**. Existing files are protected from overwrite.

On Windows, TrimVid stores its settings in `%APPDATA%\TrimVid\settings.toml`.

## Read the Rust code

- `src/timecode.rs` stores time in integer milliseconds. `Option` represents an input that may be invalid, and `checked_*` handles arithmetic overflow.
- `src/media.rs` uses `Command` to run FFmpeg and FFprobe, passing each argument separately. `Result` carries errors to the interface.
- `src/editor.rs` handles clip settings, automatic filenames and aspect-preserving dimensions.
- `src/ui.rs` handles Windows messages and owns the editor state. Background threads receive owned values and return results through channels so the window can keep responding. `src/native.rs` wraps Win32 controls and GDI drawing.
- `src/settings.rs` uses Serde to load and save TOML settings.

Run `cargo test --locked` for unit tests. With FFmpeg on `PATH`, run `cargo test --locked -- --include-ignored` to also exercise frame preview, Stream Copy, re-encoding and cancellation using synthetic footage. Set `TRIMVID_FFMPEG_FOLDER` for the tests if the tools are outside `PATH`.
