use super::*;
use crate::{e1_extras, e1_menu, e1_title};
use system_epsilon::{control::State, history::History};

impl Front<'_> {
    fn previous(&self) -> Result<Arc<Vec<u8>>, String> {
        self.shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.pixels.clone())
            .ok_or_else(|| "missing E1 background".into())
    }

    pub(in crate::session) fn home_e1(
        &mut self,
        title: &mut e1_title::Title,
        config: &mut Config,
        extra: &mut Option<e1_extras::Menu>,
    ) -> Result<Destination, String> {
        let mut carry = 0;
        let mut theme = false;
        self.music.apply_volume(config);
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            if let Some(menu) = extra.as_mut() {
                let (frame, action) = menu.tick(ms, &input)?;
                self.publish(frame)?;
                match action {
                    Some(e1_extras::Action::Music(name)) => {
                        let stem = name.strip_suffix(b".ogg").ok_or("invalid E1 music entry")?;
                        self.music.play(
                            &self.game.root,
                            Dialect::E1,
                            stem,
                            true,
                            &self.shared.audio,
                            &self.shared.services.cancelled,
                        )?;
                    }
                    Some(e1_extras::Action::StopMusic) => self.music.stop(&self.shared.audio)?,
                    Some(e1_extras::Action::Close) => {
                        menu.remember_page(config)?;
                        self.storage.persist_config(config)?;
                        *extra = None;
                        self.music.stop(&self.shared.audio)?;
                        title.resume(config);
                        theme = false;
                    }
                    Some(e1_extras::Action::Replay { script, flag }) => {
                        menu.remember_page(config)?;
                        self.storage.persist_config(config)?;
                        self.music.stop(&self.shared.audio)?;
                        return Ok(Destination::E1Replay(script, flag));
                    }
                    None => {}
                }
                continue;
            }
            let (frame, action) = title.tick(ms, &input)?;
            self.publish(frame)?;
            if let Some(name) = title.bgm() {
                if !theme {
                    self.music.play(
                        &self.game.root,
                        Dialect::E1,
                        name.as_bytes(),
                        true,
                        &self.shared.audio,
                        &self.shared.services.cancelled,
                    )?;
                    theme = true;
                }
            } else if theme {
                self.music.command(
                    &self.game.root,
                    Sound::FadeMusic(1000),
                    &self.shared.audio,
                    &self.shared.services.cancelled,
                )?;
                theme = false;
            }
            if title.take_selection_sound() {
                self.sound("sys_010")?;
            }
            match action {
                Some(e1_title::Action::Start) => return Ok(Destination::Start),
                Some(e1_title::Action::Load) => {
                    if let Some(id) = self.slots(config, None)? {
                        return Ok(Destination::Load(id));
                    }
                    title.resume(config);
                }
                Some(e1_title::Action::Config) => {
                    self.settings_e1(config, None)?;
                    title.resume(config);
                }
                Some(e1_title::Action::Extra) => {
                    *extra = Some(e1_extras::Menu::new(&self.game.root, config, 0x0f)?);
                }
                Some(e1_title::Action::Exit) => return Ok(Destination::Exit),
                None => {}
            }
        }
        Ok(Destination::Exit)
    }

    pub(super) fn settings_e1(
        &mut self,
        config: &mut Config,
        book: Option<&system_epsilon::control::Notebook>,
    ) -> Result<(), String> {
        let mut menu = crate::e1_settings::Menu::new(&self.game.root, config, self.previous()?)?;
        if let Some(book) = book {
            menu.set_notebook(book)?;
        }
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let before = config.as_bytes()[0];
            let (frame, close) = menu.tick(ms, &input, config)?;
            self.publish(frame)?;
            if config.as_bytes()[0] != before {
                let id = self.shared.window_id.fetch_add(1, Ordering::Relaxed);
                let request = shinki_emu_sdk::runtime::WindowCommand::SetFullscreen(before == 0);
                if shinki_emu_sdk::native::window_request(&self.shared.services, id, &request)
                    .is_err()
                {
                    config
                        .set_e1_setting(system_epsilon::e1_settings::Setting::Fullscreen, before)
                        .map_err(|_| "invalid fullscreen setting")?;
                }
            }
            self.music.apply_volume(config);
            if menu.take_stop_voice() {
                self.music.advance();
            }
            if let Some(stem) = menu.take_selection_sound() {
                self.sound(stem)?;
            }
            if let Some((stem, gain)) = menu.take_preview() {
                self.music.voice_volume(gain);
                self.music.command(
                    &self.game.root,
                    Sound::Voice {
                        stem,
                        repeat: false,
                    },
                    &self.shared.audio,
                    &self.shared.services.cancelled,
                )?;
            }
            if close {
                self.storage.persist_config(config)?;
                break;
            }
        }
        self.music.advance();
        Ok(())
    }

    pub(super) fn history_e1(
        &mut self,
        history: &History,
        state: &State,
        encoding: &'static encoding_rs::Encoding,
    ) -> Result<(), String> {
        if history.entries().len() <= 1 {
            return Ok(());
        }
        let mut menu =
            crate::e1_history::Menu::new(&self.game.root, history, encoding, self.previous()?)?;
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let (frame, close) = menu.tick(ms, &input)?;
            self.publish(frame)?;
            if let Some(stem) = menu.take_voice() {
                self.music
                    .voice_volume(state.config().e1_voice_gain_for(&stem, state.notebook()));
                self.music.command(
                    &self.game.root,
                    Sound::Voice {
                        stem: &stem,
                        repeat: false,
                    },
                    &self.shared.audio,
                    &self.shared.services.cancelled,
                )?;
            }
            if close {
                break;
            }
        }
        self.music.advance();
        Ok(())
    }

    pub(in crate::session) fn e1_action(
        &mut self,
        action: e1_menu::Action,
        state: &mut State,
        history: &History,
        encoding: &'static encoding_rs::Encoding,
        preview: Option<&[u8]>,
        replay: bool,
    ) -> Result<Option<Navigation>, String> {
        use e1_menu::Action;
        match action {
            Action::Config => {
                let (config, book) = state.settings_and_notebook();
                self.settings_e1(config, book)?;
            }
            Action::Backlog => self.history_e1(history, state, encoding)?,
            Action::Save if !replay && self.storage.writable && preview.is_some() => {
                return self
                    .slots(state.config_mut(), preview)
                    .map(|v| v.map(Navigation::Save));
            }
            Action::Load if !replay => {
                return self
                    .slots(state.config_mut(), None)
                    .map(|v| v.map(Navigation::Load));
            }
            Action::Exit => {
                let frame = self.previous()?;
                let mut menu = if replay {
                    crate::e1_exit::Menu::new_replay(&self.game.root, frame)?
                } else {
                    crate::e1_exit::Menu::new(&self.game.root, frame)?
                };
                return self.e1_exit_dialog(&mut menu);
            }
            Action::Close | Action::Save | Action::Load => {}
        }
        Ok(None)
    }

    pub(in crate::session) fn confirm_replay_return(
        &mut self,
    ) -> Result<Option<Navigation>, String> {
        let mut menu = crate::e1_exit::Menu::confirm_replay(&self.game.root, self.previous()?)?;
        self.e1_exit_dialog(&mut menu)
    }

    fn e1_exit_dialog(
        &mut self,
        menu: &mut crate::e1_exit::Menu,
    ) -> Result<Option<Navigation>, String> {
        let mut carry = 0;
        self.pump.reset_clock();
        while let Some((ms, input)) = self.tick(&mut carry)? {
            let (frame, choice) = menu.tick(ms, &input)?;
            self.publish(frame)?;
            if let Some(exit) = choice {
                if exit {
                    return Ok(Some(Navigation::Exit));
                }
                if menu.return_to_title() {
                    return Ok(Some(Navigation::Title));
                }
                break;
            }
        }
        Ok(None)
    }
}
