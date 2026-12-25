//! Epsilon and Omega movies. The frontend suspends ticks while paused; only played PCM
//! moves the movie clock until the audio track ends.
use shinki_emu_sdk::{
    CoreError,
    host_audio::HostAudioSink,
    resolve_game_file,
    runtime::{AudioSink, KeyCode, KeyState, PointerButton, RuntimeEvent},
    video::{
        AudioOutputFormat, DecodeCompletion, DecodedMediaPacket as Packet, VideoDecoderWorker,
        VideoLimits, stage_movie_file,
    },
};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const RATE: u32 = 48_000;
type Update = (Option<Arc<Vec<u8>>>, bool);

pub(crate) struct Movie {
    dimensions: (u32, u32),
    frame_bytes: usize,
    decoder: Option<VideoDecoderWorker>,
    requesting: bool,
    eof: bool,
    video: VecDeque<Packet>,
    audio: VecDeque<Vec<i16>>,
    buffer: Vec<f32>,
    submitted: u64,
    position_us: u64,
    video_end_us: u64,
}

fn source_error(error: std::io::Error) -> CoreError {
    CoreError::invalid("IG_MOVIE_SOURCE", error.to_string())
}

fn time_us(frames: u64) -> u64 {
    (frames * 1_000_000 + u64::from(RATE / 2)) / u64::from(RATE)
}

fn pending(sink: &HostAudioSink) -> Result<u64, String> {
    if let Some(p) = sink.progress_v2().map_err(|e| e.to_string())? {
        Ok(p.accepted_frames
            .saturating_sub(p.played_frames)
            .saturating_sub(p.discarded_frames))
    } else {
        let p = sink.progress().map_err(|e| e.to_string())?;
        Ok(p.accepted_frames.saturating_sub(p.played_frames))
    }
}

pub(crate) fn skip(input: &[RuntimeEvent]) -> bool {
    input.iter().any(|event| {
        matches!(
            event,
            RuntimeEvent::PointerButton {
                button: PointerButton::Primary | PointerButton::Secondary,
                state: KeyState::Pressed,
            } | RuntimeEvent::Key {
                code: KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space | KeyCode::Escape,
                state: KeyState::Pressed,
                ..
            }
        )
    })
}

fn present(queue: &mut VecDeque<Packet>, position_us: u64) -> Option<Arc<Vec<u8>>> {
    let mut latest = None;
    while matches!(queue.front(), Some(Packet::Video { packet, .. }) if packet.pts_us <= position_us)
    {
        latest = queue.pop_front();
    }
    let Packet::Video { bgra8, .. } = latest? else {
        unreachable!()
    };
    let mut pixels = bgra8
        .try_into_vec()
        .unwrap_or_else(|shared| shared.as_slice().to_vec());
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(pixels))
}

impl Movie {
    // Japanese executable 004237EC / 0042383D, shared update at 0042D460.
    pub(crate) fn open(root: &Path, state: u8) -> Result<Self, String> {
        let name = match state {
            0x18 => "cartagra_op.mpg",
            0x2e => "staffroll.mpg",
            _ => return Err(format!("unknown E2 movie state {state:#x}")),
        };
        Self::open_file(root, name, (800, 600))
    }

    pub(crate) fn omega(root: &Path, movie: system_omega::control::Movie) -> Result<Self, String> {
        let path = movie.path();
        if let Some(("video", leaf)) = path.split_once('/')
            && root.join("video.iga").try_exists().unwrap_or(false)
        {
            let archive = crate::Archive::open(root, "video.iga").map_err(|e| e.to_string())?;
            if archive.lookup(leaf.to_ascii_lowercase().as_bytes()).is_some() {
                return Self::open_iga(root, "video.iga", leaf.to_owned(), (1280, 720));
            }
        }
        Self::open_file(root, path, (1280, 720))
    }

    fn open_iga(
        root: &Path,
        archive_name: &'static str,
        entry_name: String,
        dimensions: (u32, u32),
    ) -> Result<Self, String> {
        let frame_bytes = (dimensions.0 * dimensions.1 * 4) as usize;
        let root = root.to_owned();
        let limits = VideoLimits {
            max_video_frame_bytes: frame_bytes,
            max_encoded_bytes: 256 * 1024 * 1024,
            ..VideoLimits::default()
        };
        let decoder = VideoDecoderWorker::open_preferred_file(
            move |stop| {
                let mut archive = crate::Archive::open(&root, archive_name).map_err(source_error)?;
                let mut input = archive.entry(entry_name.as_bytes()).map_err(source_error)?;
                let mut remaining = input.limit();
                if remaining == 0 || remaining > limits.max_encoded_bytes as u64 {
                    return Err(CoreError::invalid("IG_MOVIE_SOURCE", "invalid movie size"));
                }
                let mut file = stage_movie_file(None, "ig-movie-").map_err(source_error)?;
                let mut buffer = vec![0; 256 * 1024];
                while remaining != 0 {
                    if stop.load(Ordering::Acquire) {
                        return Err(CoreError::invalid("IG_MOVIE_CANCELLED", "movie closed"));
                    }
                    let count = buffer.len().min(remaining as usize);
                    input
                        .read_exact(&mut buffer[..count])
                        .map_err(source_error)?;
                    file.write_all(&buffer[..count]).map_err(source_error)?;
                    remaining -= count as u64;
                }
                Ok(file)
            },
            None,
            limits,
            Some(AudioOutputFormat {
                sample_rate: RATE,
                channels: 2,
            }),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            dimensions,
            frame_bytes,
            decoder: Some(decoder),
            requesting: true,
            eof: false,
            video: VecDeque::new(),
            audio: VecDeque::new(),
            buffer: Vec::new(),
            submitted: 0,
            position_us: 0,
            video_end_us: 0,
        })
    }

    fn open_file(root: &Path, name: &str, dimensions: (u32, u32)) -> Result<Self, String> {
        let frame_bytes = (dimensions.0 * dimensions.1 * 4) as usize;
        let path = resolve_game_file(root, name).map_err(|e| e.to_string())?;
        let limits = VideoLimits {
            max_video_frame_bytes: frame_bytes,
            ..VideoLimits::default()
        };
        let decoder = VideoDecoderWorker::open_preferred_file(
            move |stop| {
                let mut input = File::open(path).map_err(source_error)?;
                let mut remaining = input.metadata().map_err(source_error)?.len();
                if remaining == 0 || remaining > limits.max_encoded_bytes as u64 {
                    return Err(CoreError::invalid("IG_MOVIE_SOURCE", "invalid movie size"));
                }
                let mut file = stage_movie_file(None, "ig-movie-").map_err(source_error)?;
                let mut buffer = vec![0; 256 * 1024];
                while remaining != 0 {
                    if stop.load(Ordering::Acquire) {
                        return Err(CoreError::invalid("IG_MOVIE_CANCELLED", "movie closed"));
                    }
                    let count = buffer.len().min(remaining as usize);
                    input
                        .read_exact(&mut buffer[..count])
                        .map_err(source_error)?;
                    file.write_all(&buffer[..count]).map_err(source_error)?;
                    remaining -= count as u64;
                }
                Ok(file)
            },
            None,
            limits,
            Some(AudioOutputFormat {
                sample_rate: RATE,
                channels: 2,
            }),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            dimensions,
            frame_bytes,
            decoder: Some(decoder),
            requesting: true,
            eof: false,
            video: VecDeque::new(),
            audio: VecDeque::new(),
            buffer: Vec::new(),
            submitted: 0,
            position_us: 0,
            video_end_us: 0,
        })
    }

    fn decode(&mut self) -> Result<(), String> {
        let decoder = self.decoder.as_mut().unwrap();
        if let Some(result) = decoder.poll().map_err(|e| e.to_string())? {
            self.requesting = false;
            match result {
                DecodeCompletion::Opened(config) => {
                    if !config.has_audio || !config.has_video {
                        return Err("movie requires both MPEG video and audio".into());
                    }
                }
                DecodeCompletion::Packets { packets, eof } => {
                    self.eof = eof;
                    for item in packets {
                        match item {
                            Packet::Video {
                                ref packet,
                                ref bgra8,
                            } => {
                                if (packet.width, packet.height) != self.dimensions
                                    || bgra8.len() != self.frame_bytes
                                {
                                    return Err("invalid movie dimensions".into());
                                }
                                self.video_end_us = packet.pts_us + packet.duration_us;
                                self.video.push_back(item);
                            }
                            Packet::Audio { packet, samples } => {
                                if packet.sample_rate != RATE
                                    || packet.channels != 2
                                    || samples.len() != packet.frame_count as usize * 2
                                {
                                    return Err("invalid E2 movie PCM".into());
                                }
                                self.audio.push_back(samples);
                            }
                        }
                    }
                }
                DecodeCompletion::Seeked { .. } => return Err("unexpected movie seek".into()),
            }
        }
        if !self.requesting && !self.eof && self.video.len() < 6 && self.audio.len() < 6 {
            decoder
                .request_next(8, 4 * self.frame_bytes + 128 * 1024)
                .map_err(|e| e.to_string())?;
            self.requesting = true;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        if let Some(worker) = self.decoder.take() {
            worker.close().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Own the host PCM queue exclusively between opening and completion.
    /// On session cancellation the host cancels audio and dropping Movie joins the worker.
    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
        sink: &HostAudioSink,
        cancelled: &AtomicBool,
    ) -> Result<Update, String> {
        if self.decoder.is_none() || cancelled.load(Ordering::Acquire) {
            self.finish()?;
            return Ok((None, true));
        }
        if skip(input) {
            if self.submitted != 0 && !sink.discard_pending().map_err(|e| e.to_string())? {
                sink.flush().map_err(|e| e.to_string())?;
            }
            self.finish()?;
            return Ok((None, true));
        }
        self.decode()?;
        let mut queued = pending(sink)?;
        // Native MPEG packets are merged by PTS, with both tracks starting at
        // zero in E2. A later video PTS proves the PCM tail has ended even if
        // the bounded video queue prevents pulling the final EOF marker.
        let played = time_us(self.submitted.saturating_sub(queued));
        if queued == 0
            && self.audio.is_empty()
            && (self.eof
                || matches!(
                    self.video.back(), Some(Packet::Video { packet, .. }) if packet.pts_us > played
                ))
        {
            self.position_us = played.max(
                self.position_us
                    .saturating_add(u64::from(elapsed_ms) * 1000),
            );
        } else {
            self.position_us = played;
        }
        while queued < u64::from(RATE / 30)
            && let Some(samples) = self.audio.pop_front()
        {
            self.buffer.clear();
            self.buffer
                .extend(samples.iter().map(|&sample| f32::from(sample) / 32768.0));
            let Some(buffer) = sink
                .write(std::mem::take(&mut self.buffer))
                .map_err(|e| e.to_string())?
            else {
                self.finish()?;
                return Ok((None, true));
            };
            self.buffer = buffer;
            let frames = (samples.len() / 2) as u64;
            self.submitted += frames;
            queued += frames;
        }
        let frame = present(&mut self.video, self.position_us);
        let done = self.eof
            && self.video.is_empty()
            && self.audio.is_empty()
            && queued == 0
            && self.position_us >= self.video_end_us;
        if done {
            self.finish()?;
        }
        Ok((frame, done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shinki_emu_sdk::video::{VideoColorMetadata, VideoFramePacket};

    fn frame(pts_us: u64, red: u8) -> Packet {
        Packet::Video {
            packet: VideoFramePacket {
                generation: 1,
                sequence: pts_us,
                resource_id: String::new(),
                pts_us,
                duration_us: 16_667,
                width: 1,
                height: 1,
                color: VideoColorMetadata::default(),
            },
            bgra8: vec![3, 2, red, 255].into(),
        }
    }

    #[test]
    fn late_tick_drops_stale_frames_but_never_presents_early() {
        let mut queue = VecDeque::from([frame(0, 1), frame(16_667, 4), frame(33_333, 5)]);
        assert_eq!(
            present(&mut queue, time_us(800)).unwrap().as_slice(),
            &[4, 2, 3, 255]
        );
        assert!(present(&mut queue, time_us(1599)).is_none());
        assert_eq!(
            present(&mut queue, time_us(1600)).unwrap().as_slice(),
            &[5, 2, 3, 255]
        );
    }

    #[test]
    fn releasing_previous_click_does_not_skip_movie() {
        let button = |state| RuntimeEvent::PointerButton {
            button: PointerButton::Primary,
            state,
        };
        assert!(!skip(&[button(KeyState::Released)]));
        assert!(skip(&[button(KeyState::Pressed)]));
    }
}
