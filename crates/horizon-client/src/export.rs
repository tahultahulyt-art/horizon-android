//! Stage C export: encodes rendered RGBA frames to an MP4. Android goes
//! through the platform's MediaCodec H.264 encoder and media muxer (all
//! on-device, no extra libraries); other platforms report unsupported so
//! the shared game code compiles everywhere.
//!
//! Frame pacing is the caller's: `encode_frame` takes the timestamp, so a
//! recording plays back at exact 60/120fps however long rendering took.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(target_os = "android")]
pub use imp::VideoEncoder;

#[cfg(not(target_os = "android"))]
pub use stub::VideoEncoder;

#[cfg(not(target_os = "android"))]
mod stub {
    use super::*;

    pub struct VideoEncoder {
        _private: (),
    }

    impl VideoEncoder {
        pub fn new(_path: &Path, _width: u32, _height: u32, _fps: u32) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "video export needs the Android build",
            ))
        }

        pub fn encode_frame(&mut self, _rgba: &[u8], _pts_us: u64) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "video export needs the Android build",
            ))
        }

        pub fn finish(&mut self) -> io::Result<()> {
            Ok(())
        }

        pub fn abort(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use ndk::media::media_format::MediaFormat;
    use ndk::media::media_codec::{
        DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec,
        MediaCodecDirection,
    };
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    /// `MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible`.
    const COLOR_YUV420_FLEXIBLE: i32 = 0x7F42_0888;
    /// `MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Planar` (I420).
    const COLOR_YUV420_PLANAR: i32 = 19;
    /// `AMediaCodec` buffer flag `BUFFER_FLAG_END_OF_STREAM`.
    const FLAG_EOS: u32 = 4;
    /// `AMediaCodec` buffer flag `BUFFER_FLAG_CODEC_CONFIG`.
    const FLAG_CODEC_CONFIG: u32 = 2;
    /// `AMediaCodec` buffer flag `BUFFER_FLAG_KEY_FRAME`.
    const FLAG_KEY_FRAME: u32 = 1;

    pub struct VideoEncoder {
        codec: MediaCodec,
        muxer: *mut ndk_sys::AMediaMuxer,
        file: std::fs::File,
        path: PathBuf,
        width: usize,
        height: usize,
        planar: bool,
        stride: usize,
        slice_height: usize,
        track: Option<usize>,
        muxer_started: bool,
        scratch: Vec<u8>,
        done: bool,
    }

    // The encoder lives on the game thread; nothing here is shared.
    unsafe impl Send for VideoEncoder {}

    impl VideoEncoder {
        pub fn new(path: &Path, width: u32, height: u32, fps: u32) -> io::Result<Self> {
            let codec = MediaCodec::from_encoder_type("video/avc")
                .ok_or_else(|| io::Error::other("no H.264 encoder on this device"))?;
            let mut format = MediaFormat::new();
            format.set_str("mime", "video/avc");
            format.set_i32("width", width as i32);
            format.set_i32("height", height as i32);
            format.set_i32("color-format", COLOR_YUV420_FLEXIBLE);
            // Motion-heavy 1080p60 lands around 15 Mbps; scale with the frame.
            let bitrate = (u64::from(width) * u64::from(height) * u64::from(fps) / 7)
                .clamp(6_000_000, 30_000_000);
            format.set_i32("bitrate", bitrate as i32);
            format.set_i32("frame-rate", fps as i32);
            format.set_i32("i-frame-interval", 1);
            codec
                .configure(&format, None, MediaCodecDirection::Encoder)
                .map_err(|e| io::Error::other(format!("encoder configure: {e}")))?;
            codec
                .start()
                .map_err(|e| io::Error::other(format!("encoder start: {e}")))?;
            // The codec's resolved input layout: planar (I420) or the
            // semiplanar (NV12) flexible default, with its row padding.
            let input = codec.input_format();
            let planar = input.i32("color-format") == Some(COLOR_YUV420_PLANAR);
            let stride = input
                .i32("stride")
                .map_or(width as usize, |s| s.max(width as i32) as usize);
            let slice_height = input
                .i32("slice-height")
                .map_or(height as usize, |s| s.max(height as i32) as usize);
            let file = std::fs::File::create(path)?;
            let muxer = unsafe {
                ndk_sys::AMediaMuxer_new(
                    file.as_raw_fd(),
                    ndk_sys::OutputFormat::AMEDIAMUXER_OUTPUT_FORMAT_MPEG_4,
                )
            };
            if muxer.is_null() {
                return Err(io::Error::other("could not create the MP4 muxer"));
            }
            Ok(Self {
                codec,
                muxer,
                file,
                path: path.to_path_buf(),
                width: width as usize,
                height: height as usize,
                planar,
                stride,
                slice_height,
                track: None,
                muxer_started: false,
                scratch: Vec::new(),
                done: false,
            })
        }

        /// One frame of packed RGBA at the constructor's size; `pts_us` is
        /// its presentation time in microseconds.
        pub fn encode_frame(&mut self, rgba: &[u8], pts_us: u64) -> io::Result<()> {
            if self.done {
                return Err(io::Error::other("encode after finish"));
            }
            if rgba.len() != self.width * self.height * 4 {
                return Err(io::Error::other("frame size mismatch"));
            }
            self.convert(rgba);
            // A frame this big always lands after a short wait; 100 ms keeps
            // a stalled codec from spinning.
            let input = loop {
                match self
                    .codec
                    .dequeue_input_buffer(Duration::from_millis(100))
                    .map_err(|e| io::Error::other(format!("encoder input: {e}")))?
                {
                    DequeuedInputBufferResult::Buffer(buffer) => break buffer,
                    DequeuedInputBufferResult::TryAgainLater => self.drain(false)?,
                }
            };
            let mut input = input;
            let target = input.buffer_mut();
            let len = self.scratch.len().min(target.len());
            for (dst, src) in target.iter_mut().zip(self.scratch.iter()).take(len) {
                dst.write(*src);
            }
            self.codec
                .queue_input_buffer(input, 0, len, pts_us, 0)
                .map_err(|e| io::Error::other(format!("encoder queue: {e}")))?;
            self.drain(false)
        }

        /// RGBA -> the codec's YUV 4:2:0 layout (BT.601 studio swing) in
        /// `scratch`, honoring the stride/slice-height it asked for.
        fn convert(&mut self, rgba: &[u8]) {
            let (w, h, stride, slice) = (self.width, self.height, self.stride, self.slice_height);
            let y_plane = stride * slice;
            let c_plane = (stride / 2) * (slice / 2) * if self.planar { 1 } else { 2 };
            self.scratch.clear();
            self.scratch.resize(y_plane + 2 * c_plane, 0u8);
            // Chroma sits at its own plane offset: I420 is Y, U, V; NV12 is
            // Y, interleaved VU. Both at half resolution.
            let (u_off, v_off) = if self.planar {
                (y_plane, y_plane + c_plane)
            } else {
                (y_plane, y_plane)
            };
            let scratch = &mut self.scratch;
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let (r, g, b) = (
                        i32::from(rgba[i]),
                        i32::from(rgba[i + 1]),
                        i32::from(rgba[i + 2]),
                    );
                    scratch[y * stride + x] =
                        (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
                    // 2x2 box sampling for chroma, anchored at even pixels.
                    if x % 2 == 0 && y % 2 == 0 {
                        let (mut sr, mut sg, mut sb, mut n) = (0i32, 0i32, 0i32, 0i32);
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let (xx, yy) = (x + dx, y + dy);
                                if xx < w && yy < h {
                                    let j = (yy * w + xx) * 4;
                                    sr += i32::from(rgba[j]);
                                    sg += i32::from(rgba[j + 1]);
                                    sb += i32::from(rgba[j + 2]);
                                    n += 1;
                                }
                            }
                        }
                        let (r, g, b) = (sr / n, sg / n, sb / n);
                        let u = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255);
                        let v = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255);
                        let ci = (y / 2) * (stride / 2) + (x / 2);
                        if self.planar {
                            scratch[u_off + ci] = u as u8;
                            scratch[v_off + ci] = v as u8;
                        } else {
                            scratch[u_off + 2 * ci] = v as u8;
                            scratch[v_off + 2 * ci + 1] = u as u8;
                        }
                    }
                }
            }
        }

        /// Writes every finished output buffer to the muxer. `finish`
        /// drains until the codec's end-of-stream marker, giving up after
        /// about twenty seconds rather than hanging the game.
        fn drain(&mut self, finish: bool) -> io::Result<()> {
            let mut waits = 0u32;
            loop {
                let timeout = if finish {
                    Duration::from_millis(500)
                } else {
                    Duration::ZERO
                };
                match self
                    .codec
                    .dequeue_output_buffer(timeout)
                    .map_err(|e| io::Error::other(format!("encoder output: {e}")))?
                {
                    DequeuedOutputBufferInfoResult::OutputFormatChanged => {
                        if self.track.is_none() {
                            let format = self.codec.output_format();
                            let track = unsafe {
                                ndk_sys::AMediaMuxer_addTrack(self.muxer, format.as_ptr())
                            };
                            if track < 0 {
                                return Err(io::Error::other("muxer refused the video track"));
                            }
                            self.track = Some(track as usize);
                            let status = unsafe { ndk_sys::AMediaMuxer_start(self.muxer) };
                            if status != ndk_sys::media_status_t::AMEDIA_OK {
                                return Err(io::Error::other("muxer start failed"));
                            }
                            self.muxer_started = true;
                        }
                    }
                    DequeuedOutputBufferInfoResult::Buffer(output) => {
                        let info = output.info();
                        let flags = info.flags();
                        if flags & FLAG_CODEC_CONFIG == 0
                            && info.size() > 0
                            && self.muxer_started
                        {
                            let data = output.buffer();
                            let start = info.offset() as usize;
                            let size = info.size() as usize;
                            let sample = ndk_sys::AMediaCodecBufferInfo {
                                offset: 0,
                                size: info.size(),
                                presentationTimeUs: info.presentation_time_us(),
                                flags: flags & FLAG_KEY_FRAME,
                            };
                            let status = unsafe {
                                ndk_sys::AMediaMuxer_writeSampleData(
                                    self.muxer,
                                    self.track.unwrap_or(0),
                                    data[start..start + size].as_ptr(),
                                    &sample,
                                )
                            };
                            if status != ndk_sys::media_status_t::AMEDIA_OK {
                                return Err(io::Error::other("muxer write failed"));
                            }
                        }
                        let eos = flags & FLAG_EOS != 0;
                        self.codec
                            .release_output_buffer(output, false)
                            .map_err(|e| io::Error::other(format!("encoder release: {e}")))?;
                        if eos {
                            return Ok(());
                        }
                    }
                    DequeuedOutputBufferInfoResult::TryAgainLater
                    | DequeuedOutputBufferInfoResult::OutputBuffersChanged => {
                        if !finish {
                            return Ok(());
                        }
                        waits += 1;
                        if waits > 40 {
                            return Err(io::Error::other("encoder never signalled end of stream"));
                        }
                    }
                }
            }
        }

        /// Ends the stream, drains and closes a valid MP4.
        pub fn finish(&mut self) -> io::Result<()> {
            // Signal end of input, then drain to the codec's own EOS marker.
            if let Ok(DequeuedInputBufferResult::Buffer(input)) =
                self.codec.dequeue_input_buffer(Duration::from_millis(500))
            {
                let _ = self
                    .codec
                    .queue_input_buffer(input, 0, 0, 0, FLAG_EOS);
            }
            self.done = true;
            self.drain(true)?;
            let _ = self.codec.stop();
            if self.muxer_started {
                let status = unsafe { ndk_sys::AMediaMuxer_stop(self.muxer) };
                if status != ndk_sys::media_status_t::AMEDIA_OK {
                    return Err(io::Error::other("muxer stop failed"));
                }
            }
            unsafe { ndk_sys::AMediaMuxer_delete(self.muxer) };
            self.muxer = std::ptr::null_mut();
            Ok(())
        }

        /// Drops everything and removes the partial file.
        pub fn abort(&mut self) -> io::Result<()> {
            let _ = self.codec.stop();
            if !self.muxer.is_null() {
                unsafe { ndk_sys::AMediaMuxer_delete(self.muxer) };
                self.muxer = std::ptr::null_mut();
            }
            let _ = std::fs::remove_file(&self.path);
            Ok(())
        }
    }

    impl Drop for VideoEncoder {
        fn drop(&mut self) {
            let _ = self.codec.stop();
            if !self.muxer.is_null() {
                unsafe { ndk_sys::AMediaMuxer_delete(self.muxer) };
            }
            let _ = &self.file;
        }
    }
}
