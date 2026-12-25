#[path = "e1.rs"]
mod e1;
#[path = "omega.rs"]
mod omega;

pub(super) enum Navigation {
    Map(system_epsilon::map::Selection),
    Save(u32),
    Load(u32),
    Title,
    Exit,
}
use super::*;
use crate::{backlog, extras, persistence::Storage, settings, slots, title::Title};
use system_epsilon::{audio::Command as Sound, save::Config, settings::Setting, title::Action};

pub(super) enum Destination {
    Start,
    Load(u32),
    Replay(Vec<u8>),
    E1Replay(Vec<u8>, u8),
    Exit,
}

pub(super) struct Front<'a> {
    pub shared: &'a Shared,
    pub pump: &'a mut CommandPump<Command>,
    pub game: &'a Game,
    pub storage: &'a Storage,
    pub controls: &'a mut Controls,
    pub music: &'a mut Music,
    pub generation: &'a mut u64,
    pub start: Instant,
}

impl Front<'_> {
    pub(super) fn omega_opening(
        &mut self,
        renderer: &mut Renderer,
        transitions_off: bool,
    ) -> Result<(), String> {
        let mut opening = system_omega::opening::Opening::default();
        let mut carry = 0;
        let mut last = None;
        self.pump.reset_clock();
        while let Some(frame) = opening.frame() {
            if last != Some(frame) {
                self.publish(Some(renderer.omega_opening(frame)?))?;
                last = Some(frame);
            }
            let Some((ms, events)) = self.tick(&mut carry)? else {
                return Ok(());
            };
            let pressed = events.iter().any(|e| {
                matches!(
                    e,
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed
                    } | RuntimeEvent::Key {
                        code: KeyCode::ControlLeft
                            | KeyCode::ControlRight
                            | KeyCode::Enter
                            | KeyCode::Space,
                        state: KeyState::Pressed,
                        ..
                    }
                )
            });
            opening.advance(ms, pressed, transitions_off);
        }
        self.publish(Some(renderer.current_frame()))?;
        self.pump.reset_clock();
        Ok(())
    }

    pub(super) fn omega_credits(
        &mut self,
        renderer: &mut Renderer,
        credits: system_omega::credits::Credits,
        skippable: bool,
    ) -> Result<(), String> {
        self.music.play(
            &self.game.root,
            Dialect::O1,
            credits.music(),
            false,
            &self.shared.audio,
            &self.shared.services.cancelled,
        )?;
        self.pump.reset_clock();
        let mut carry = 0;
        let mut ms = 0;
        let mut last = None;
        while let Some(frame) = credits.frame(ms) {
            if last != Some(frame) {
                self.publish(Some(renderer.omega_credits(frame)?))?;
                last = Some(frame);
            }
            let Some((elapsed, events)) = self.tick(&mut carry)? else {
                break;
            };
            if skippable
                && (crate::movie::skip(&events)
                    || events.iter().any(|event| {
                        matches!(
                            event,
                            RuntimeEvent::Key {
                                code: KeyCode::ControlLeft | KeyCode::ControlRight,
                                state: KeyState::Pressed,
                                ..
                            }
                        )
                    }))
            {
                break;
            }
            ms = ms.saturating_add(elapsed);
        }
        self.music.stop(&self.shared.audio)?;
        self.pump.reset_clock();
        Ok(())
    }

    fn publish(&mut self, pixels: Option<Arc<Vec<u8>>>) -> Result<(), String> {
        if let Some(pixels) = pixels {
            if self.controls.front_base == 0 || self.controls.front_last != *self.generation {
                self.controls.front_base = (*self.generation).saturating_add(1);
            }
            publish_frame(self.shared, self.start, self.generation, pixels)?;
            self.controls.front_last = *self.generation;
        }
        Ok(())
    }

    fn tick(&mut self, carry: &mut u64) -> Result<Option<(u32, Vec<RuntimeEvent>)>, String> {
        self.tick_audio(carry, true)
    }

    fn tick_audio(
        &mut self,
        carry: &mut u64,
        mix: bool,
    ) -> Result<Option<(u32, Vec<RuntimeEvent>)>, String> {
        loop {
            let Some(tick) = self.pump.next_tick(|| self.shared.services.is_cancelled()) else {
                return Ok(None);
            };
            let paused = self.controls.paused();
            let mut input = match tick.command {
                Some(Command::Input(displayed, events)) => {
                    for event in &events {
                        match *event {
                            RuntimeEvent::WindowFocused { focused } => {
                                self.controls.unfocused = !focused
                            }
                            RuntimeEvent::WindowSuspended { suspended } => {
                                self.controls.suspended = suspended
                            }
                            _ => {}
                        }
                    }
                    let fresh = displayed == *self.generation
                        || (self.controls.front_last == *self.generation
                            && self.controls.front_base != 0
                            && displayed >= self.controls.front_base);
                    if fresh {
                        events
                    } else {
                        events
                            .into_iter()
                            .filter(|event| {
                                matches!(
                                    event,
                                    RuntimeEvent::Key {
                                        state: KeyState::Released,
                                        ..
                                    }
                                )
                            })
                            .collect()
                    }
                }
                Some(Command::Pause(value)) => {
                    self.controls.explicit = value;
                    vec![]
                }
                _ => vec![],
            };
            if self.controls.paused() {
                self.shared
                    .state
                    .store(abi::SESSION_PAUSED, Ordering::Release);
                continue;
            }
            self.shared
                .state
                .store(abi::SESSION_RUNNING, Ordering::Release);
            if paused {
                input.clear();
            } else {
                *carry = carry.saturating_add(tick.elapsed_ns);
            }
            if mix {
                self.music.pump(&self.shared.audio)?;
            }
            let elapsed = (*carry / 1_000_000).min(u64::from(u32::MAX)) as u32;
            *carry %= 1_000_000;
            return Ok(Some((elapsed, input)));
        }
    }

    pub(super) fn click_wait(
        &mut self,
        renderer: &mut Renderer,
        indicator: bool,
        delay: u32,
    ) -> Result<(), String> {
        // 10022090 checks the skip latch directly, unlike ordinary dialogue.
        if self.controls.omega_playback == system_omega::control::Playback::Skip {
            return Ok(());
        }
        let mut wait = system_omega::control::ClickWait::default();
        let mut carry = 0;
        let mut last = None;
        let voiced = self.music.voice_active();
        let previous = if indicator {
            self.shared
                .published
                .lock()
                .unwrap()
                .as_ref()
                .map(|p| p.pixels.clone())
        } else {
            None
        };
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            if input.iter().any(|e| {
                matches!(
                    e,
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed
                    } | RuntimeEvent::Key {
                        code: KeyCode::Enter
                            | KeyCode::Space
                            | KeyCode::ControlLeft
                            | KeyCode::ControlRight,
                        state: KeyState::Pressed,
                        ..
                    }
                ) || matches!(e,RuntimeEvent::Wheel{delta_y,..} if *delta_y<0.0)
            }) {
                break;
            }
            if wait.tick(
                ms,
                self.controls.omega_playback == system_omega::control::Playback::Auto,
                delay,
                voiced.then(|| self.music.voice_active()),
            ) {
                break;
            }
            if indicator && last != Some(wait.frame()) {
                let frame = renderer
                    .omega_indicator(previous.as_deref().map(Vec::as_slice), wait.frame())?;
                self.publish(Some(frame))?;
                last = Some(wait.frame());
            }
        }
        if last.is_some() {
            self.publish(Some(previous.unwrap_or_else(|| renderer.current_frame())))?;
        }
        Ok(())
    }

    pub(super) fn play_movie(
        &mut self,
        mut movie: crate::movie::Movie,
        skippable: bool,
        restore: Option<&Renderer>,
    ) -> Result<bool, String> {
        let mut carry = 0;
        self.pump.reset_clock();
        if !self
            .shared
            .audio
            .discard_pending()
            .map_err(|e| e.to_string())?
        {
            self.shared.audio.flush().map_err(|e| e.to_string())?;
        }
        let mut last = None;
        while let Some((ms, input)) = self.tick_audio(&mut carry, false)? {
            let (pixels, done) = movie.tick(
                ms,
                if skippable { &input } else { &[] },
                &self.shared.audio,
                &self.shared.services.cancelled,
            )?;
            if restore.is_some() && pixels.is_some() {
                last = pixels.clone();
            }
            self.publish(pixels)?;
            if done {
                if self.shared.services.is_cancelled() {
                    return Ok(false);
                }
                if let (Some(renderer), Some(frame)) = (restore, last) {
                    let mut elapsed = 0u32;
                    while elapsed < 2000 {
                        let Some((delta, _)) = self.tick(&mut carry)? else {
                            return Ok(false);
                        };
                        elapsed = elapsed.saturating_add(delta).min(2000);
                        self.publish(Some(renderer.fade_page(&frame, elapsed, 2000)))?;
                    }
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn e1_chapter_card(
        &mut self,
        renderer: &mut Renderer,
        index: u8,
        skip_mode: bool,
    ) -> Result<(), String> {
        use crate::e1_cards::{ChapterAudio, ChapterCard};
        let previous = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.pixels.clone())
            .unwrap_or_else(|| renderer.current_frame());
        let mut card = ChapterCard::new(&self.game.root, index, previous)?;
        self.music.effect(
            &self.game.root,
            1,
            b"se054",
            true,
            &self.shared.services.cancelled,
        )?;
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let (pixels, audio, done) = card.tick(ms, &input, skip_mode);
            self.publish(pixels)?;
            match audio {
                Some(ChapterAudio::FadeOut(duration)) => {
                    self.music.command(
                        &self.game.root,
                        Sound::FadeEffect(duration),
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                }
                Some(ChapterAudio::Stop) => {
                    self.music.command(
                        &self.game.root,
                        Sound::StopEffect(1),
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                }
                None => {}
            }
            if done {
                renderer.end_card(false);
                break;
            }
        }
        self.pump.reset_clock();
        Ok(())
    }

    pub(super) fn presentation(
        &mut self,
        kind: crate::vm::Presentation,
        renderer: &mut Renderer,
        state: &mut system_epsilon::control::State,
        encoding: &'static encoding_rs::Encoding,
        history: &system_epsilon::history::History,
        replay: bool,
    ) -> Result<Option<Navigation>, String> {
        use crate::vm::Presentation;
        let mut carry = 0;
        let root = &self.game.root;
        self.pump.reset_clock();
        match kind {
            Presentation::Movie(state) => {
                self.play_movie(crate::movie::Movie::open(root, state)?, true, None)?;
            }
            Presentation::Chapter(index) => {
                let mut card = crate::chapter::Chapter::new(root, index)?
                    .with_backdrop(renderer.current_frame())?;
                let mut held = false;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    for event in input {
                        if let RuntimeEvent::Key {
                            code: KeyCode::ControlLeft | KeyCode::ControlRight,
                            state,
                            ..
                        } = event
                        {
                            held = state == KeyState::Pressed;
                        }
                    }
                    let (pixels, done) = card.tick(ms, held)?;
                    self.publish(pixels)?;
                    if done {
                        renderer.end_card(true);
                        break;
                    }
                }
            }
            Presentation::Prologue => {
                let mut sequence = crate::prologue::Prologue::new(root)?;
                self.music.stop(&self.shared.audio)?;
                if state.config().bgm_gain() > 0.0 {
                    self.music.play(
                        root,
                        Dialect::E2,
                        b"ama06a",
                        false,
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                }
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let skip = input.iter().any(|event| {
                        matches!(
                            event,
                            RuntimeEvent::Key {
                                code: KeyCode::ControlLeft | KeyCode::ControlRight,
                                state: KeyState::Pressed,
                                ..
                            }
                        )
                    });
                    let (frame, done) = sequence.tick(ms, skip)?;
                    self.publish(frame)?;
                    if done {
                        self.music.stop(&self.shared.audio)?;
                        state.finish_prologue();
                        renderer.end_card(false);
                        break;
                    }
                }
            }
            Presentation::Staff => {
                use crate::staff::{Audio, Staff};
                let mut sequence = Staff::new(root)?.with_backdrop(renderer.current_frame())?;
                let unlocked = state.global(1, 0) || state.global(1, 1);
                self.music.stop(&self.shared.audio)?;
                self.music.play(
                    root,
                    Dialect::E2,
                    b"ama22",
                    false,
                    &self.shared.audio,
                    &self.shared.services.cancelled,
                )?;
                let mut held = false;
                let mut fast = false;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let mut secondary = false;
                    let mut advance = false;
                    for event in input {
                        match event {
                            RuntimeEvent::PointerButton {
                                button: PointerButton::Primary,
                                state,
                            } => {
                                held = state == KeyState::Pressed;
                            }
                            RuntimeEvent::PointerButton {
                                button: PointerButton::Secondary,
                                state: KeyState::Pressed,
                            } => secondary = true,
                            RuntimeEvent::Key {
                                code: KeyCode::ControlLeft | KeyCode::ControlRight,
                                state,
                                ..
                            } => {
                                fast = state == KeyState::Pressed;
                                advance |= fast;
                            }
                            _ => {}
                        }
                    }
                    sequence.controls(unlocked, secondary, held, fast);
                    let (frame, done) = sequence.tick(ms, advance)?;
                    self.publish(frame)?;
                    match sequence.take_audio() {
                        Some(Audio::Fade) => self.music.command(
                            root,
                            Sound::FadeMusic(3500),
                            &self.shared.audio,
                            &self.shared.services.cancelled,
                        )?,
                        Some(Audio::Stop) => self.music.stop(&self.shared.audio)?,
                        None => {}
                    }
                    if done {
                        renderer.end_card(false);
                        break;
                    }
                }
            }
            Presentation::E1Staff(mode) => {
                use crate::staff::Audio;
                let mut staff = crate::e1_staff::Staff::new(root, mode)?
                    .with_front(renderer.current_frame())?;
                let unlocked = state.global(1, usize::from(mode - 0x1e));
                self.music.stop(&self.shared.audio)?;
                self.music.play(
                    root,
                    Dialect::E1,
                    if mode == 0x1e {
                        b"staffroll1"
                    } else {
                        b"staffroll2"
                    },
                    false,
                    &self.shared.audio,
                    &self.shared.services.cancelled,
                )?;
                let mut fast = false;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    for event in &input {
                        if let RuntimeEvent::Key {
                            code: KeyCode::ControlLeft | KeyCode::ControlRight,
                            state,
                            ..
                        } = event
                        {
                            fast = *state == KeyState::Pressed;
                        }
                    }
                    staff.controls(unlocked, fast);
                    let (pixels, done) = staff.tick(ms, &input)?;
                    self.publish(pixels)?;
                    match staff.take_audio() {
                        Some(Audio::Fade) => self.music.command(
                            root,
                            Sound::FadeMusic(3500),
                            &self.shared.audio,
                            &self.shared.services.cancelled,
                        )?,
                        Some(Audio::Stop) => self.music.stop(&self.shared.audio)?,
                        None => {}
                    }
                    if done {
                        renderer.end_card(false);
                        break;
                    }
                }
            }
            Presentation::Map(tag, a, b) => {
                let mut map = crate::map::Map::new(root, state, tag, a, b)?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (frame, selection) = map.tick(ms, &input)?;
                    self.publish(frame)?;
                    if selection.is_some() {
                        return Ok(selection.map(Navigation::Map));
                    }
                }
            }
            Presentation::Inference(mode, index) => {
                let mut inference = crate::inference::Inference::new(root, state, mode, index)?;
                inference.set_encoding(encoding);
                inference.set_background(renderer.current_frame())?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (frame, selected) = inference.tick(ms, &input)?;
                    if let Some(cue) = inference.take_cue() {
                        let stem = cue
                            .strip_prefix("se/")
                            .and_then(|s| s.strip_suffix(".ogg"))
                            .ok_or("invalid inference cue")?;
                        self.sound(stem)?;
                    }
                    self.publish(frame)?;
                    if let Some(ids) = selected {
                        state.set_investigation(ids);
                    }
                    if inference.take_system_menu() {
                        if let Some(next) =
                            self.system_menu(state, history, encoding, None, replay)?
                        {
                            return Ok(Some(next));
                        }
                        self.pump.reset_clock();
                    }
                    if inference.done() {
                        break;
                    }
                }
            }
            Presentation::Card(tag, a, b) => {
                let mut card = crate::e1_cards::Cards::new(root, tag, a, b, state)?
                    .with_front(renderer.current_frame())?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (pixels, done) = card.tick(ms, &input)?;
                    self.publish(pixels)?;
                    if done {
                        renderer.end_card(false);
                        break;
                    }
                }
            }
            Presentation::ClosePage(duration) => {
                self.fade_to_front(renderer, duration)?;
            }
            Presentation::GameOver => {
                let mut card = render::GameOver::new(root, renderer)?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (pixels, done) = card.tick(ms, crate::movie::skip(&input));
                    self.publish(pixels)?;
                    if done {
                        renderer.end_card(false);
                        break;
                    }
                }
            }
            Presentation::Calendar => {
                let mut card = render::Calendar::new(renderer)?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (pixels, done) = card.tick(ms, crate::movie::skip(&input))?;
                    self.publish(pixels)?;
                    if done {
                        card.finish(renderer);
                        break;
                    }
                }
            }
            Presentation::Eye(variant) => {
                let mut card = crate::eyecatch::EyeCatch::new(root, variant)?
                    .with_front(renderer.current_frame())?;
                while let Some((ms, input)) = self.tick(&mut carry)? {
                    let (pixels, done) = card.tick(ms, crate::movie::skip(&input))?;
                    self.publish(pixels)?;
                    if done {
                        renderer.end_card(false);
                        break;
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn notebook(
        &mut self,
        state: &mut system_epsilon::control::State,
    ) -> Result<(), String> {
        let previous = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.pixels.clone())
            .ok_or("missing notebook background")?;
        let mut book = crate::notebook::Notebook::new(&self.game.root, state)?;
        book.set_background(previous.clone())?;
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let (frame, close) = book.tick(ms, &input)?;
            self.publish(frame)?;
            if close {
                book.apply(state);
                self.publish(Some(previous))?;
                break;
            }
        }
        Ok(())
    }

    pub(super) fn system_menu(
        &mut self,
        state: &mut system_epsilon::control::State,
        history: &system_epsilon::history::History,
        encoding: &'static encoding_rs::Encoding,
        preview: Option<&[u8]>,
        replay: bool,
    ) -> Result<Option<Navigation>, String> {
        use crate::e1_menu::{Action, Menu};
        let previous = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.pixels.clone())
            .ok_or("missing E1 menu background")?;
        let mut menu = Menu::new(&self.game.root, previous.clone())?;
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let (pixels, action) = menu.tick(ms, &input)?;
            self.publish(pixels)?;
            match action {
                Some(Action::Close) => {
                    self.publish(Some(previous))?;
                    break;
                }
                Some(action) => {
                    self.publish(Some(previous.clone()))?;
                    let result =
                        self.e1_action(action, state, history, encoding, preview, replay)?;
                    if result.is_none() {
                        self.publish(Some(previous))?;
                    }
                    return Ok(result);
                }
                None => {}
            }
        }
        Ok(None)
    }

    fn sound(&mut self, stem: &str) -> Result<(), String> {
        if self.game.dialect == crate::vm::Dialect::E1 {
            self.music.system_sound(
                &self.game.root,
                stem.as_bytes(),
                &self.shared.services.cancelled,
            )
        } else {
            self.music.effect(
                &self.game.root,
                0,
                stem.as_bytes(),
                false,
                &self.shared.services.cancelled,
            )
        }
    }

    fn voice(&mut self, stem: &[u8], config: &Config) -> Result<(), String> {
        self.music.voice_volume(config.voice_gain(stem));
        self.music.command(
            &self.game.root,
            Sound::Voice {
                stem,
                repeat: false,
            },
            &self.shared.audio,
            &self.shared.services.cancelled,
        )
    }

    pub(super) fn fade_to_front(
        &mut self,
        renderer: &Renderer,
        duration: u32,
    ) -> Result<(), String> {
        let mut carry = 0;
        self.pump.reset_clock();
        let source = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.pixels.clone())
            .ok_or("page fade without displayed frame")?;
        let mut elapsed = 0u32;
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let skip = input.iter().any(|event| {
                matches!(
                    event,
                    RuntimeEvent::Key {
                        code: KeyCode::ControlLeft | KeyCode::ControlRight,
                        state: KeyState::Pressed,
                        ..
                    }
                )
            });
            if ms == 0 && !skip {
                continue;
            }
            elapsed = if skip {
                duration
            } else {
                elapsed.saturating_add(ms)
            };
            self.publish(Some(renderer.fade_page(&source, elapsed, duration)))?;
            if elapsed >= duration {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn omega_slots(
        &mut self,
        renderer: &mut Renderer,
        config: &system_omega::control::State,
        saving: bool,
        encoding: &'static encoding_rs::Encoding,
    ) -> Result<Option<u8>, String> {
        use crate::render::omega_slots::Card;
        use system_omega::slots::{Action, Browser, Target};
        let (page, marker) = config.slot_selection().map_err(|_| "invalid Omega page")?;
        let mut browser = Browser {
            page,
            saving,
            ..Default::default()
        };
        let mut cards = Card::page(&self.storage.directory, page)?;
        let mut last = None;
        let mut carry = 0;
        self.pump.reset_clock();
        loop {
            if last != Some(browser) {
                self.publish(Some(
                    renderer.omega_slots(&browser, &cards, marker, encoding)?,
                ))?;
                last = Some(browser);
            }
            let Some((_, input)) = self.tick(&mut carry)? else {
                return Ok(None);
            };
            for e in input {
                let action = match e {
                    RuntimeEvent::PointerMove { x, y } => {
                        browser.point(x, y);
                        continue;
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => browser.cancel(),
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::NumpadEnter,
                        state: KeyState::Pressed,
                        ..
                    } => browser.activate(|i| cards[i].available(saving)),
                    RuntimeEvent::Key {
                        code:
                            code @ (KeyCode::ArrowLeft
                            | KeyCode::ArrowRight
                            | KeyCode::ArrowUp
                            | KeyCode::ArrowDown),
                        state: KeyState::Pressed | KeyState::Repeated,
                        ..
                    } => {
                        if browser.dialog.is_some() {
                            browser.hover =
                                Some(if matches!(code, KeyCode::ArrowLeft | KeyCode::ArrowUp) {
                                    Target::Yes
                                } else {
                                    Target::No
                                });
                        } else {
                            let delta = match code {
                                KeyCode::ArrowUp => 9,
                                KeyCode::ArrowDown => 1,
                                _ => 5,
                            };
                            browser.hover = Some(Target::Card(match browser.hover {
                                Some(Target::Card(i)) => (i + delta) % 10,
                                _ => 0,
                            }));
                        }
                        continue;
                    }
                    _ => continue,
                };
                match action {
                    Action::Remain => {}
                    Action::Close => return Ok(None),
                    Action::Select(id) => return Ok(Some(id)),
                    Action::Refresh => cards = Card::page(&self.storage.directory, browser.page)?,
                }
                break;
            }
        }
    }

    pub(super) fn confirm_omega_load(&mut self, renderer: &mut Renderer) -> Result<bool, String> {
        let previous = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .ok_or("missing Omega dialogue")?
            .pixels
            .clone();
        let base = roukaku_media_core::TextureFrame::from_vec(1280, 720, previous.as_ref().clone())
            .map_err(|e| e.to_string())?;
        let mut carry = 0;
        let mut elapsed = 0u32;
        let mut hover = None;
        let mut last = None;
        self.pump.reset_clock();
        while let Some((ms, events)) = self.tick(&mut carry)? {
            elapsed = elapsed.saturating_add(ms).min(500);
            for event in events {
                match event {
                    RuntimeEvent::PointerMove { x, y } => hover = omega_confirmation_hit(x, y),
                    RuntimeEvent::Key {
                        code: KeyCode::ArrowLeft | KeyCode::ArrowRight,
                        state: KeyState::Pressed,
                        ..
                    } => hover = Some(!hover.unwrap_or(true)),
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        self.publish(Some(previous))?;
                        return Ok(false);
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::NumpadEnter,
                        state: KeyState::Pressed,
                        ..
                    } if elapsed == 500 => {
                        if let Some(ok) = hover {
                            self.publish(Some(previous))?;
                            return Ok(ok);
                        }
                    }
                    _ => {}
                }
            }
            let state = (hover, (255 * elapsed / 500) as u8);
            if last != Some(state) {
                self.publish(Some(renderer.omega_confirm_load(&base, state.0, state.1)?))?;
                last = Some(state);
            }
        }
        Ok(false)
    }

    pub(super) fn hide_dialogue(&mut self, renderer: &Renderer) -> Result<(), String> {
        self.publish(Some(renderer.current_frame()))?;
        self.pump.reset_clock();
        let mut carry = 0;
        while let Some((_, events)) = self.tick(&mut carry)? {
            if events.iter().any(|event| {
                matches!(
                    event,
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary | PointerButton::Secondary,
                        state: KeyState::Pressed
                    } | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::Space | KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    }
                )
            }) {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn e2_system(&mut self, replay: bool) -> Result<crate::e2_menu::Action, String> {
        let mut menu = crate::e2_menu::Menu::new(&self.game.root)?;
        if replay {
            menu.confirm_replay(
                self.game.e2_menu_encoding().map_err(|e| e.to_string())? == encoding_rs::GBK,
            )?;
        }
        self.publish(menu.frame()?)?;
        self.pump.reset_clock();
        let mut carry = 0;
        while let Some((elapsed, events)) = self.tick(&mut carry)? {
            if let Some(action) = menu.input(&events) {
                return Ok(action);
            }
            menu.advance_hover(elapsed);
            self.publish(menu.frame()?)?;
        }
        Ok(crate::e2_menu::Action::Close)
    }

    pub fn slots(
        &mut self,
        config: &mut Config,
        preview: Option<&[u8]>,
    ) -> Result<Option<u32>, String> {
        if config.revision() == system_epsilon::Revision::E1 {
            let mut menu = crate::e1_slots::Menu::new(
                &self.game.root,
                config,
                &self.storage.directory,
                preview,
            )?;
            self.pump.reset_clock();
            let mut carry = 0;
            while let Some((ms, input)) = self.tick(&mut carry)? {
                let (frame, close) = menu.tick(ms, &input, config)?;
                self.publish(frame)?;
                if let Some(id) = menu.take_slot() {
                    return Ok(Some(id));
                }
                if close {
                    break;
                }
            }
            return Ok(None);
        }
        self.e2_slots(config, preview, None)
    }

    pub(super) fn clip_slots(
        &mut self,
        config: &mut Config,
        preview: Option<&[u8]>,
    ) -> Result<Option<u32>, String> {
        let backdrop = self
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .ok_or("missing dialogue frame")?
            .pixels
            .clone();
        self.e2_slots(config, preview, Some(backdrop))
    }

    fn e2_slots(
        &mut self,
        config: &mut Config,
        preview: Option<&[u8]>,
        backdrop: Option<std::sync::Arc<Vec<u8>>>,
    ) -> Result<Option<u32>, String> {
        let mut menu = slots::Menu::new(
            &self.game.root,
            config,
            &self.storage.directory,
            preview.is_some(),
            backdrop,
            self.game
                .e2_menu_encoding()
                .map_err(|_| "invalid E2 script override")?,
        )?;
        if let Some(frame) = preview {
            menu.set_preview(frame)?;
        }
        self.pump.reset_clock();
        let mut carry = 0;
        while let Some((elapsed, input)) = self.tick(&mut carry)? {
            let (frame, close) = menu.tick(elapsed, &input, config)?;
            self.publish(frame)?;
            if let Some(id) = menu.take_slot() {
                if preview.is_some() {
                    self.controls.memo = menu.take_memo();
                }
                return Ok(Some(id));
            }
            if close {
                break;
            }
        }
        Ok(None)
    }

    pub fn settings(&mut self, config: &mut Config) -> Result<(), String> {
        let mut menu = settings::Menu::new(&self.game.root, config)?;
        if let Some(frame) = self.shared.published.lock().unwrap().as_ref() {
            menu.set_backdrop(&frame.pixels)?;
        }
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((elapsed, input)) = self.tick(&mut carry)? {
            let before = config
                .setting(Setting::Fullscreen)
                .map_err(|_| "invalid fullscreen flag")?;
            let (frame, close) = menu.tick(elapsed, &input, config)?;
            self.publish(frame)?;
            if config
                .setting(Setting::Fullscreen)
                .map_err(|_| "invalid fullscreen flag")?
                != before
            {
                let id = self.shared.window_id.fetch_add(1, Ordering::Relaxed);
                let command = shinki_emu_sdk::runtime::WindowCommand::SetFullscreen(before == 0);
                if shinki_emu_sdk::native::window_request(&self.shared.services, id, &command)
                    .is_err()
                {
                    config
                        .set_setting(Setting::Fullscreen, before)
                        .map_err(|_| "cannot restore fullscreen setting")?;
                }
            }
            self.music.apply_volume(config);
            if let Some(stem) = menu.take_selection_sound() {
                self.sound(stem)?;
            }
            if let Some(index) = menu.take_preview() {
                self.voice(format!("che{:03}", index + 1).as_bytes(), config)?;
            }
            if close {
                self.storage.persist_config(config)?;
                break;
            }
        }
        self.music.advance();
        Ok(())
    }

    pub fn history(
        &mut self,
        vm: &crate::vm::Vm<'_, '_>,
        encoding: &'static encoding_rs::Encoding,
    ) -> Result<(), String> {
        let config = vm
            .epsilon_state()
            .ok_or("history requires Epsilon")?
            .config();
        let mut menu = backlog::Menu::new(&self.game.root, vm.history(), encoding)?;
        if let Some(frame) = self.shared.published.lock().unwrap().as_ref() {
            menu.set_background(frame.pixels.clone())?;
        }
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((elapsed, input)) = self.tick(&mut carry)? {
            let (frame, close) = menu.tick(elapsed, &input)?;
            self.publish(frame)?;
            if let Some(stem) = menu.take_voice() {
                self.voice(&stem, config)?;
            }
            if close {
                break;
            }
        }
        self.music.advance();
        Ok(())
    }

    pub fn home(
        &mut self,
        title: &mut Title,
        config: &mut Config,
        extra: &mut Option<extras::Menu>,
    ) -> Result<Destination, String> {
        let mut carry = 0;
        let mut bgm = None;
        self.music.apply_volume(config);
        self.pump.reset_clock();
        while let Some((elapsed, input)) = self.tick(&mut carry)? {
            if let Some(menu) = extra.as_mut() {
                let (frame, close) = menu.tick(elapsed, &input, config)?;
                self.publish(frame)?;
                if let Some(stem) = menu.take_selection_sound() {
                    self.sound(stem)?;
                }
                match menu.take_action() {
                    Some(extras::Action::Replay(name)) => {
                        self.music.stop(&self.shared.audio)?;
                        return Ok(Destination::Replay(name));
                    }
                    Some(extras::Action::Music(name)) => self.music.play(
                        &self.game.root,
                        self.game.dialect,
                        &name,
                        true,
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?,
                    Some(extras::Action::StopMusic) => self.music.stop(&self.shared.audio)?,
                    None => {}
                }
                if close {
                    *extra = None;
                    title.resume(&self.game.root, config)?;
                    bgm = None;
                    self.music.stop(&self.shared.audio)?;
                }
                continue;
            }
            let (frame, action) = title.tick(elapsed, &input)?;
            self.publish(frame)?;
            if title.bgm() != bgm {
                bgm = title.bgm();
                if let Some(name) = bgm {
                    self.music.play(
                        &self.game.root,
                        self.game.dialect,
                        name.as_bytes(),
                        true,
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                } else {
                    self.music.command(
                        &self.game.root,
                        Sound::FadeMusic(1200),
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                }
            }
            if title.take_selection_sound() {
                self.sound("TitleD_001")?;
            }
            match action {
                None => continue,
                Some(Action::Exit) => return Ok(Destination::Exit),
                Some(Action::Start) => return Ok(Destination::Start),
                Some(Action::Load) => {
                    if let Some(id) = self.slots(config, None)? {
                        return Ok(Destination::Load(id));
                    }
                }
                Some(Action::Config) => self.settings(config)?,
                Some(Action::Extra) => {
                    *extra = Some(extras::Menu::new(&self.game.root, config)?);
                    continue;
                }
            }
            title.resume(&self.game.root, config)?;
            self.pump.reset_clock();
        }
        Ok(Destination::Exit)
    }
}

fn omega_confirmation_hit(x: f32, y: f32) -> Option<bool> {
    if !(379.0..413.0).contains(&y) {
        return None;
    }
    if (527.0..598.0).contains(&x) {
        Some(true)
    } else if (682.0..753.0).contains(&x) {
        Some(false)
    } else {
        None
    }
}

#[test]
fn omega_quick_load_requires_explicit_yes() {
    assert_eq!(omega_confirmation_hit(527., 379.), Some(true));
    assert_eq!(omega_confirmation_hit(598., 379.), None);
    assert_eq!(omega_confirmation_hit(682., 412.), Some(false));
    assert_eq!(omega_confirmation_hit(682., 413.), None);
}
