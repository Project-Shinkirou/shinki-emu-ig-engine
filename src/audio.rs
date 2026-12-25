//! Script-driven stereo buses, clocked by the host PCM endpoint.
use crate::{Archive, vm::Dialect};
use shinki_emu_sdk::{
    NativeAudioConverter, decode_audio,
    host_audio::HostAudioSink,
    runtime::{AudioSink, PcmFormat, PcmFormatSpec},
};
use std::{
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use system_epsilon::audio::Command;

const RATE: u32 = 48_000;
const CHUNK: usize = 512;

pub(crate) fn configure(sink: &HostAudioSink) -> Result<(), String> {
    sink.configure(PcmFormatSpec {
        sample_rate: RATE,
        channels: 2,
        format: PcmFormat::F32,
    })
    .map_err(|e| e.to_string())
}

struct Fade {
    elapsed: u64,
    duration: u64,
    out: bool,
}

impl Fade {
    fn new(ms: u32, out: bool) -> Self {
        Self {
            elapsed: 0,
            duration: u64::from(ms) * u64::from(RATE / 1000),
            out,
        }
    }
}

struct Track {
    samples: Vec<f32>,
    cursor: usize,
    repeat: bool,
    volume: f32,
    bus: f32,
    fade: Option<Fade>,
}

impl Track {
    fn new(samples: Vec<f32>, repeat: bool, fade_ms: u32) -> Self {
        Self {
            samples,
            cursor: 0,
            repeat,
            volume: 1.0,
            bus: 1.0,
            fade: (fade_ms != 0).then(|| Fade::new(fade_ms, false)),
        }
    }

    fn fade_out(slot: &mut Option<Self>, ms: u32) {
        if ms == 0 {
            *slot = None;
        } else if let Some(track) = slot {
            track.fade = Some(Fade::new(ms, true));
        }
    }

    fn mix(&mut self, output: &mut [f32]) -> usize {
        let mut written = 0;
        for frame in output.as_chunks_mut::<2>().0 {
            let mut gain = self.volume * self.bus;
            if let Some(fade) = &mut self.fade {
                // The timer computes an integer percentage; the native backend
                // then maps amplitude to hundredths of a dB via 2000 log10(x).
                let percent = fade.elapsed * 100 / fade.duration;
                gain *= (if fade.out { 100 - percent } else { percent }) as f32 / 100.0;
                fade.elapsed += 1;
            }
            frame[0] += self.samples[self.cursor] * gain;
            frame[1] += self.samples[self.cursor + 1] * gain;
            self.cursor += 2;
            written += 2;
            if let Some(fade) = &self.fade
                && fade.elapsed == fade.duration
            {
                if fade.out {
                    self.cursor = self.samples.len();
                    break;
                }
                self.fade = None;
            }
            if self.cursor == self.samples.len() {
                if !self.repeat {
                    break;
                }
                self.cursor = 0;
            }
        }
        written
    }
}

fn decode(bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<f32>, String> {
    let sound = decode_audio(bytes, 16 * 1024 * 1024, cancel).map_err(|e| e.to_string())?;
    let frames = sound.frames.len();
    if frames == 0 {
        return Err("empty audio stream".into());
    }
    let wanted = (frames as u64 * u64::from(RATE)).div_ceil(u64::from(sound.sample_rate));
    if wanted > 16 * 1024 * 1024 {
        return Err("music exceeds PCM budget".into());
    }
    let mut converter = NativeAudioConverter::new(sound.sample_rate, 2, RATE, 2)?;
    let mut skip = converter.output_delay() * 2;
    let mut pcm = Vec::with_capacity(wanted as usize * 2);
    let mut block = [0.0; 2048];
    let mut chunks = sound.frames.chunks(1024);
    while pcm.len() < wanted as usize * 2 {
        if cancel.load(Ordering::Acquire) {
            return Err("music decode cancelled".into());
        }
        let chunk = chunks.next().unwrap_or_default();
        for (dst, frame) in block.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
            dst.copy_from_slice(&[frame.left, frame.right]);
        }
        block[chunk.len() * 2..].fill(0.0);
        converter.convert(&block, |samples| {
            let trim = skip.min(samples.len());
            skip -= trim;
            let len = (wanted as usize * 2 - pcm.len()).min(samples.len() - trim);
            pcm.extend_from_slice(&samples[trim..trim + len]);
            Ok(())
        })?;
    }
    Ok(pcm)
}

fn load(
    archive: &mut Option<Archive>,
    root: &Path,
    file: &str,
    stem: &[u8],
    cancel: &AtomicBool,
) -> Result<Vec<f32>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("audio load cancelled".into());
    }
    if stem.is_empty()
        || !stem
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("invalid audio resource name".into());
    }
    let mut name = stem.to_ascii_lowercase();
    name.extend_from_slice(b".ogg");
    let loose = std::str::from_utf8(&name).map_err(|_| "unsupported audio name")?;
    let directory = file.split_once('.').unwrap().0;
    let limit = if directory == "se" {
        16 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    };
    let relative = format!("{directory}/{loose}");
    match root.join(&relative).symlink_metadata() {
        Ok(_) => {
            let path = shinki_emu_sdk::resolve_game_file(root, &relative)
                .map_err(|_| "invalid audio overlay")?;
            let input = std::fs::File::open(path).map_err(|_| "cannot open audio overlay")?;
            let size = input
                .metadata()
                .map_err(|_| "cannot stat audio overlay")?
                .len();
            return read_audio(input, size, limit, cancel);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("cannot inspect audio overlay".into()),
    }
    let archive = match archive {
        Some(archive) => archive,
        None => {
            archive.insert(Archive::open(root, file).map_err(|_| "cannot mount audio archive")?)
        }
    };
    let entry = archive.entry(&name).map_err(|_| "audio entry missing")?;
    let size = entry.limit();
    read_audio(entry, size, limit, cancel)
}

fn read_audio(
    mut entry: impl Read,
    size: u64,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<Vec<f32>, String> {
    if size > limit {
        return Err("audio exceeds input budget".into());
    }
    let mut bytes = vec![0; size as usize];
    entry
        .read_exact(&mut bytes)
        .map_err(|_| "truncated audio")?;
    decode(&bytes, cancel)
}

#[derive(Default)]
pub(crate) struct Music {
    archive: Option<Archive>,
    track: Option<Track>,
    current: Vec<u8>,
    sounds: Option<Archive>,
    // E1 061E9778 is independent of the script SE array at 061E977C.
    system_effect: Option<Track>,
    effects: [Option<Track>; 9],
    voices: Option<Archive>,
    voice: Option<Track>,
    // Slot zero is the only voice producer in 22..2B. Track the last
    // submitted voice frame separately so a wait includes queued audio.
    voice_end: u64,
    effect_end: [u64; 3],
    submitted: u64,
    waiting: bool,
    gains: Option<[f32; 3]>,
    buffer: Vec<f32>,
}

impl Music {
    // Script.dll records the new names before checking +8178. The VM has
    // already recorded voice/effect names; only the BGM name lives here.
    pub(crate) fn skip_omega_start(&mut self, event: &crate::vm::Event<'_>) -> bool {
        use crate::vm::Event;
        use system_omega::audio::Command as O;
        match event {
            Event::Music(stem, _) | Event::OmegaAudio(O::StartMusic(stem, _)) => {
                self.current.clear();
                self.current.extend_from_slice(stem);
                true
            }
            Event::OmegaAudio(O::Voice(_) | O::Effect { .. }) => true,
            _ => false,
        }
    }

    pub fn apply_volume(&mut self, config: &system_epsilon::save::Config) {
        let bgm = config.bgm_gain();
        let se = config.se_gain();
        self.gains = Some([bgm, se, self.gains.map_or(1.0, |g| g[2])]);
        if let Some(track) = self.track.as_mut() {
            track.bus = bgm;
        }
        for track in self
            .effects
            .iter_mut()
            .chain([&mut self.system_effect])
            .flatten()
        {
            track.bus = se;
        }
    }

    pub fn voice_volume(&mut self, value: f32) {
        self.gains.get_or_insert([1.0; 3])[2] = value;
        if let Some(track) = self.voice.as_mut() {
            track.bus = value;
        }
    }

    pub fn restore(
        &mut self,
        root: &Path,
        slot: &system_epsilon::save::Slot,
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        fn stem(name: &[u8]) -> Result<&[u8], String> {
            if name.len() <= 4
                || !name[name.len() - 4..].eq_ignore_ascii_case(b".ogg")
                || !name[..name.len() - 4]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err("invalid saved audio resource".into());
            }
            Ok(&name[..name.len() - 4])
        }
        let mut next = Music {
            gains: self.gains,
            ..Music::default()
        };
        if !slot.bgm().is_empty() {
            let key = stem(slot.bgm())?;
            let pcm = load(&mut next.archive, root, "bgm.dat", key, cancel)?;
            let mut track = Track::new(pcm, true, 0);
            track.bus = next.gains.map_or(1.0, |g| g[0]);
            next.track = Some(track);
            next.current.extend_from_slice(key);
        }
        if !slot.loop_effect().is_empty() {
            next.effect(root, 1, stem(slot.loop_effect())?, true, cancel)?;
        }
        if !sink.discard_pending().map_err(|e| e.to_string())? {
            sink.flush().map_err(|e| e.to_string())?;
        }
        *self = next;
        Ok(())
    }

    pub(crate) fn system_sound(
        &mut self,
        root: &Path,
        stem: &[u8],
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let samples = load(&mut self.sounds, root, "se.dat", stem, cancel)?;
        let mut track = Track::new(samples, false, 0);
        track.bus = self.gains.map_or(1.0, |g| g[1]);
        self.system_effect = Some(track);
        Ok(())
    }

    pub(crate) fn e1_confirm(
        &mut self,
        root: &Path,
        config: &system_epsilon::save::Config,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        // 485F30 tests byte_5B9CA59 before replacing the system sound.
        if config.as_bytes()[0x29] == 0 {
            self.system_sound(root, b"sys_010", cancel)?;
        }
        Ok(())
    }

    fn active(&self) -> bool {
        self.track.is_some()
            || self.voice.is_some()
            || self.system_effect.is_some()
            || self.effects.iter().any(Option::is_some)
    }

    pub fn effect(
        &mut self,
        root: &Path,
        channel: u8,
        stem: &[u8],
        repeat: bool,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let slot = self
            .effects
            .get_mut(usize::from(channel))
            .ok_or("invalid effect channel")?;
        let samples = load(&mut self.sounds, root, "se.dat", stem, cancel)?;
        let mut track = Track::new(samples, repeat, 0);
        track.bus = self.gains.map_or(1.0, |g| g[1]);
        *slot = Some(track);
        Ok(())
    }

    pub fn stop(&mut self, sink: &HostAudioSink) -> Result<(), String> {
        self.current.clear();
        self.track = None;
        self.discard_if_isolated(sink)
    }

    fn discard_if_isolated(&self, sink: &HostAudioSink) -> Result<(), String> {
        // The endpoint cannot remove one channel from an already mixed block.
        if self.voice.is_none()
            && self.voice_end == 0
            && self.system_effect.is_none()
            && self.effects.iter().all(Option::is_none)
            && !sink.discard_pending().map_err(|e| e.to_string())?
        {
            sink.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn play(
        &mut self,
        root: &Path,
        dialect: Dialect,
        stem: &[u8],
        repeat: bool,
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.start(root, dialect == Dialect::O1, stem, repeat, 0, sink, cancel)
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        root: &Path,
        omega: bool,
        stem: &[u8],
        repeat: bool,
        fade_ms: u32,
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if !omega && self.current.eq_ignore_ascii_case(stem) {
            return Ok(());
        }
        let file = if omega { "bgm.iga" } else { "bgm.dat" };
        let samples = load(&mut self.archive, root, file, stem, cancel)?;
        if self.track.is_some() {
            self.stop(sink)?;
        }
        self.current.clear();
        self.current.extend_from_slice(stem);
        let mut track = Track::new(samples, repeat, fade_ms);
        track.bus = self.gains.map_or(1.0, |g| g[0]);
        self.track = Some(track);
        self.pump(sink)
    }

    pub(crate) fn restore_omega_audio(
        &mut self,
        root: &Path,
        saved_stem: Option<&[u8]>,
        effect: &[u8],
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let mut next = Self {
            gains: self.gains,
            ..Default::default()
        };
        let stem = saved_stem.unwrap_or(&self.current);
        // 10028F80 destroys both effect objects but restarts only slot 1.
        if !effect.is_empty() {
            if !effect
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err("invalid Omega effect name".into());
            }
            let samples = load(&mut next.sounds, root, "se.iga", effect, cancel)?;
            let mut track = Track::new(samples, true, 0);
            track.bus = next.gains.map_or(1., |g| g[1]);
            next.effects[1] = Some(track);
        }
        if !stem.is_empty() {
            if !stem
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err("invalid Omega BGM name".into());
            }
            let pcm = load(&mut next.archive, root, "bgm.iga", stem, cancel)?;
            let mut track = Track::new(pcm, true, 0);
            track.bus = next.gains.map_or(1., |g| g[0]);
            next.track = Some(track);
            next.current.extend_from_slice(stem);
        }
        if !sink.discard_pending().map_err(|e| e.to_string())? {
            sink.flush().map_err(|e| e.to_string())?;
        }
        *self = next;
        Ok(())
    }

    pub(crate) fn current_bgm(&self) -> &[u8] {
        &self.current
    }

    pub fn omega_gains(&mut self, state: &system_omega::control::State, stem: &[u8]) {
        let gains = state.gains(stem);
        self.gains = Some(gains);
        if let Some(track) = &mut self.track {
            track.bus = gains[0];
        }
        for track in self
            .effects
            .iter_mut()
            .chain([&mut self.system_effect])
            .flatten()
        {
            track.bus = gains[1];
        }
    }

    pub(crate) fn omega_system_sound(
        &mut self,
        root: &Path,
        stem: &[u8],
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let samples = load(&mut self.sounds, root, "se.iga", stem, cancel)?;
        let mut track = Track::new(samples, false, 0);
        track.bus = self.gains.map_or(1., |g| g[1]);
        self.system_effect = Some(track);
        Ok(())
    }

    pub(crate) fn omega_preview(
        &mut self,
        root: &Path,
        state: &system_omega::control::State,
        index: usize,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let (stem, gain) = state.preview(index);
        let samples = load(&mut self.voices, root, "voice.iga", stem, cancel)?;
        self.advance();
        let mut track = Track::new(samples, false, 0);
        track.bus = gain;
        self.voice = Some(track);
        Ok(())
    }

    pub fn omega_command(
        &mut self,
        root: &Path,
        cmd: system_omega::audio::Command<'_>,
        state: &system_omega::control::State,
        automatic: bool,
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        use system_omega::audio::Command as O;
        match cmd {
            O::FadeMusic(ms) => {
                self.current.clear();
                Track::fade_out(&mut self.track, ms);
            }
            O::StartMusic(stem, ms) => return self.start(root, true, stem, true, ms, sink, cancel),
            O::Voice(stem) => {
                let samples = load(&mut self.voices, root, "voice.iga", stem, cancel)?;
                self.advance();
                let mut track = Track::new(samples, false, 0);
                track.bus = state.gains(stem)[2];
                self.voice = Some(track);
            }
            O::StopVoice { force } => {
                if force || automatic {
                    self.advance();
                }
            }
            O::Effect {
                channel,
                stem,
                repeat,
                fade,
            } => {
                let samples = load(&mut self.sounds, root, "se.iga", stem, cancel)?;
                let mut track = Track::new(samples, repeat, fade);
                track.bus = state.gains(&[])[1];
                self.effects[usize::from(channel)] = Some(track);
                self.effect_end[usize::from(channel)] = 0;
            }
            O::StopEffect { channel, fade } => {
                Track::fade_out(&mut self.effects[usize::from(channel)], fade)
            }
        }
        self.pump(sink)
    }

    pub fn command(
        &mut self,
        root: &Path,
        command: Command<'_>,
        sink: &HostAudioSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        match command {
            Command::Music {
                stem,
                repeat,
                fade_ms,
            } => {
                return self.start(root, false, stem, repeat, fade_ms, sink, cancel);
            }
            Command::StopMusic => return self.stop(sink),
            Command::FadeMusic(ms) => {
                self.current.clear();
                Track::fade_out(&mut self.track, ms);
            }
            Command::HalfMusic => {
                if let Some(track) = &mut self.track {
                    track.volume = 0.5;
                }
            }
            Command::Voice { stem, repeat } => {
                let samples = load(&mut self.voices, root, "voice.dat", stem, cancel)?;
                self.advance();
                let mut track = Track::new(samples, repeat, 0);
                track.bus = self.gains.map_or(1.0, |g| g[2]);
                self.voice = Some(track);
            }
            Command::Effect {
                channel,
                stem,
                repeat,
                fade_ms,
            } => {
                self.effect(root, channel, stem, repeat, cancel)?;
                if fade_ms != 0
                    && let Some(track) = &mut self.effects[usize::from(channel)]
                {
                    track.fade = Some(Fade::new(fade_ms, false));
                }
            }
            Command::StopEffect(channel) => {
                *self
                    .effects
                    .get_mut(usize::from(channel))
                    .ok_or("invalid effect channel")? = None;
            }
            Command::FadeEffect(ms) => Track::fade_out(&mut self.effects[1], ms),
            Command::WaitVoice(slot) => {
                // E1 mode 34 tests the selected object then releases all voices.
                if slot == 0 {
                    self.waiting = self.voice.is_some() || self.voice_end != 0;
                } else {
                    self.advance();
                }
            }
            Command::StopVoice(0) => self.advance(),
            // Only slot zero can be occupied by opcode 27.
            Command::StopVoice(_) => return Ok(()),
        }
        self.pump(sink)
    }

    pub fn voice_active(&self) -> bool {
        self.voice.is_some() || self.voice_end != 0
    }

    pub fn waiting_for_voice(&self) -> bool {
        self.waiting
    }

    pub fn advance(&mut self) {
        self.voice = None;
        self.voice_end = 0;
        self.waiting = false;
    }

    // 1001EB20 / 10022220: wait for just the selected SE object.
    pub(crate) fn wait_effect(&mut self, channel: u8, interrupt: bool) -> bool {
        let i = usize::from(channel);
        if interrupt {
            self.effects[i] = None;
            self.effect_end[i] = 0;
        }
        self.effects[i].is_some() || self.effect_end[i] != 0
    }

    fn progress(&mut self, pending: u64) {
        if self.voice.is_none() && self.submitted.saturating_sub(pending) >= self.voice_end {
            self.advance();
        }
        let played = self.submitted.saturating_sub(pending);
        for end in &mut self.effect_end {
            if *end <= played {
                *end = 0;
            }
        }
    }

    pub fn pump(&mut self, sink: &HostAudioSink) -> Result<(), String> {
        let active = self.active();
        if !active && self.voice_end == 0 && self.effect_end == [0; 3] {
            return Ok(());
        }
        let pending = if let Some(p) = sink.progress_v2().map_err(|e| e.to_string())? {
            p.accepted_frames
                .saturating_sub(p.played_frames)
                .saturating_sub(p.discarded_frames)
        } else {
            let p = sink.progress().map_err(|e| e.to_string())?;
            p.accepted_frames.saturating_sub(p.played_frames)
        };
        self.progress(pending);
        if !active || pending >= 2 * CHUNK as u64 {
            return Ok(());
        }
        self.buffer.clear();
        self.buffer.resize(CHUNK * 2, 0.0);
        let mut written = mix_slot(&mut self.voice, &mut self.buffer);
        if written != 0 {
            self.voice_end = self.submitted + (written / 2) as u64;
        }
        for slot in [&mut self.track, &mut self.system_effect] {
            written = written.max(mix_slot(slot, &mut self.buffer));
        }
        for (i, slot) in self.effects.iter_mut().enumerate() {
            let samples = mix_slot(slot, &mut self.buffer);
            if samples != 0 && i < self.effect_end.len() {
                self.effect_end[i] = self.submitted + (samples / 2) as u64;
            }
            written = written.max(samples);
        }
        self.buffer.truncate(written);
        for sample in &mut self.buffer {
            *sample = sample.clamp(-1.0, 1.0);
        }
        let Some(buffer) = sink
            .write(std::mem::take(&mut self.buffer))
            .map_err(|e| e.to_string())?
        else {
            self.track = None;
            self.current.clear();
            self.system_effect = None;
            self.effects.fill_with(|| None);
            self.effect_end = [0; 3];
            self.advance();
            return Ok(());
        };
        self.submitted += (written / 2) as u64;
        self.buffer = buffer;
        if !self.active() {
            sink.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn mix_slot(slot: &mut Option<Track>, output: &mut [f32]) -> usize {
    let Some(track) = slot else { return 0 };
    let written = track.mix(output);
    if track.cursor == track.samples.len() {
        *slot = None;
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires E1 sound archive; offline PCM only"]
    fn local_samples_e1_confirmation_preserves_script_effect() {
        use system_epsilon::{Revision, save::Config};
        let root =
            std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("壳之少女");
        let cfg = Config::initial(Revision::E1);
        let mut music = Music::default();
        let cancel = AtomicBool::new(false);
        music.apply_volume(&cfg);
        music.effect(&root, 0, b"se010", true, &cancel).unwrap();
        music.e1_confirm(&root, &cfg, &cancel).unwrap();
        let mut pcm = [0.; 512];
        assert_eq!(mix_slot(&mut music.system_effect, &mut pcm), 512);
        assert_eq!(music.effects[0].as_ref().unwrap().cursor, 0);
        music.effects[0] = None;
        assert!(music.active());
        assert_eq!(music.system_effect.as_ref().unwrap().bus, cfg.se_gain());
    }

    #[test]
    #[ignore = "requires the E2 sound and music archives; offline PCM only"]
    fn local_samples_e2_audio_rates_and_channels() {
        use std::collections::BTreeMap;
        let root = std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap())
            .join("恋狱 ～月狂病～");
        let mut selected = BTreeMap::new();
        for bank in ["se.dat", "bgm.dat"] {
            let mut archive = Archive::open(&root, bank).unwrap();
            let keys: Vec<_> = archive.names().map(<[u8]>::to_vec).collect();
            for name in keys {
                let mut input = archive.entry(&name).unwrap();
                let size = input.limit();
                let mut header = [0; 44];
                input.read_exact(&mut header).unwrap();
                assert_eq!(&header[28..35], b"\x01vorbis");
                let rate = u32::from_le_bytes(header[40..44].try_into().unwrap());
                let entry =
                    selected
                        .entry((rate, header[39]))
                        .or_insert((u64::MAX, bank, Vec::new()));
                if size < entry.0 {
                    *entry = (size, bank, name);
                }
            }
        }
        assert_eq!(
            selected.keys().copied().collect::<Vec<_>>(),
            [
                (11025, 2),
                (22050, 1),
                (22050, 2),
                (44100, 1),
                (44100, 2),
                (48000, 2)
            ]
        );
        for ((rate, channels), (size, bank, name)) in selected {
            let mut archive = Archive::open(&root, bank).unwrap();
            let mut encoded = Vec::with_capacity(size as usize);
            archive
                .entry(&name)
                .unwrap()
                .read_to_end(&mut encoded)
                .unwrap();
            let last = encoded.windows(5).rposition(|p| p == b"OggS\0").unwrap();
            let granule = u64::from_le_bytes(encoded[last + 6..last + 14].try_into().unwrap());
            let pcm = decode(&encoded, &AtomicBool::new(false)).unwrap();
            let frames = (granule * u64::from(RATE)).div_ceil(u64::from(rate));
            assert_eq!(
                pcm.len() as u64,
                frames * 2,
                "{rate} Hz, {channels} channels"
            );
            assert!(pcm.iter().all(|s| s.is_finite()));
            if channels == 1 {
                assert!(pcm.as_chunks::<2>().0.iter().all(|pair| pair[0] == pair[1]));
            }
        }
    }

    #[test]
    fn omega_skip_updates_saved_bgm_without_replacing_playing_channels() {
        use crate::vm::Event;
        use system_omega::audio::Command as O;
        let mut music = Music {
            track: Some(Track::new(vec![0.5, -0.5], true, 0)),
            ..Music::default()
        };
        assert!(music.skip_omega_start(&Event::Music(b"a", true)));
        assert_eq!(music.current_bgm(), b"a");
        assert!(music.skip_omega_start(&Event::OmegaAudio(O::StartMusic(b"b", 400))));
        assert!(music.skip_omega_start(&Event::OmegaAudio(O::Voice(b"c"))));
        assert!(music.skip_omega_start(&Event::OmegaAudio(O::Effect {
            channel: 1,
            stem: b"d",
            repeat: false,
            fade: 0
        })));
        assert_eq!(music.current_bgm(), b"b");
        let mut frame = [0.; 2];
        mix_slot(&mut music.track, &mut frame);
        assert_eq!(frame, [0.5, -0.5]);
        assert!(!music.skip_omega_start(&Event::StopMusic));
        assert!(!music.skip_omega_start(&Event::OmegaAudio(O::FadeMusic(100))));
        assert!(!music.skip_omega_start(&Event::OmegaAudio(O::StopVoice { force: true })));
        assert!(!music.skip_omega_start(&Event::OmegaAudio(O::StopEffect {
            channel: 1,
            fade: 0
        })));
    }

    #[test]
    fn looping_fades_count_stereo_frames_across_blocks() {
        let mut slot = Some(Track::new(vec![1.0, -1.0], true, 1));
        let mut first = [0.0; 48];
        mix_slot(&mut slot, &mut first);
        assert_eq!(first[0], 0.0);
        let mut second = [0.0; 50];
        mix_slot(&mut slot, &mut second);
        assert_eq!(&second[..2], &[0.5, -0.5]);
        assert_eq!(&second[48..], &[1.0, -1.0]);
        Track::fade_out(&mut slot, 1);
        let mut tail = [0.0; 100];
        assert_eq!(mix_slot(&mut slot, &mut tail), 96);
        assert_eq!(&tail[48..50], &[0.5, -0.5]);
        assert!(slot.is_none());
    }

    #[test]
    fn wait_tracks_voice_tail_not_other_channels() {
        let mut music = Music {
            submitted: 1024,
            voice_end: 600,
            waiting: true,
            track: Some(Track::new(vec![0.5; 2], true, 0)),
            ..Music::default()
        };
        music.progress(425);
        assert!(music.waiting_for_voice());
        music.progress(424);
        assert!(!music.waiting_for_voice());
        assert!(music.track.is_some());
    }
}

#[test]
fn omega_effect_wait_tracks_only_its_own_pcm_tail() {
    let mut music = Music {
        submitted: 100,
        voice_end: 100,
        effect_end: [70, 80, 90],
        ..Default::default()
    };
    music.progress(20);
    assert!(!music.wait_effect(0, false));
    assert!(!music.wait_effect(1, false));
    assert!(music.wait_effect(2, false));
    music.effects[2] = Some(Track::new(vec![0.25; 16], true, 0));
    music.progress(10);
    assert!(music.wait_effect(2, false));
    assert!(!music.wait_effect(2, true));
    assert!(music.voice_active());
}
