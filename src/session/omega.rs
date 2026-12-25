use super::*;
use system_omega::control::{
    State,
    settings::{Hit, Panel},
};

impl Front<'_> {
    pub(in crate::session) fn home_omega(
        &mut self,
        renderer: &mut Renderer,
        state: &mut State,
    ) -> Result<Destination, String> {
        use system_omega::{
            control::Gallery,
            title::{Menu, PAGES, Page, TRACKS, Target, VOICES, next_image},
        };
        let theme: &[u8] = if state.unlocked(1) {
            b"bgm15"
        } else {
            b"bgm14"
        };
        let mut menu = Menu::default();
        let mut gallery = None;
        let mut viewport = system_omega::title::Viewport::default();
        let mut carry = 0;
        let end = if state.unlocked(1) { 6200 } else { 9813 };
        let mut time = if state.overlay_enabled() { 0 } else { end };
        let mut previous = None;
        self.music.play(
            &self.game.root,
            Dialect::O1,
            theme,
            true,
            &self.shared.audio,
            &self.shared.services.cancelled,
        )?;
        self.pump.reset_clock();
        loop {
            if previous != Some((menu, time)) {
                let pixels = if let Some(index) = menu.cg {
                    let (_, folder, name) =
                        next_image(gallery.as_ref().ok_or("missing CG table")?, state, index)
                            .ok_or("invalid gallery selection")?;
                    renderer.omega_cg(folder, name, &mut viewport)?
                } else {
                    renderer.omega_title(menu, state, time)?
                };
                self.publish(Some(pixels))?;
                previous = Some((menu, time));
            }
            let Some((delta, events)) = self.tick(&mut carry)? else {
                return Ok(Destination::Exit);
            };
            if time < end {
                time = if crate::movie::skip(&events) {
                    end
                } else {
                    time.saturating_add(delta).min(end)
                };
                continue;
            }
            for event in events {
                let cancel = match event {
                    RuntimeEvent::Wheel { delta_y, .. } if menu.cg.is_some() => {
                        if viewport.wheel(delta_y) {
                            previous = None;
                        }
                        continue;
                    }
                    RuntimeEvent::PointerMove { x, y } => {
                        if menu.cg.is_none() {
                            menu.hover = menu.hit(x, y, state);
                        }
                        continue;
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::Space,
                        state: KeyState::Pressed,
                        ..
                    } => false,
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => true,
                    _ => continue,
                };
                if let Some(i) = menu.cg {
                    viewport = Default::default();
                    menu.cg = if cancel || i % 10 == 9 {
                        None
                    } else {
                        gallery
                            .as_ref()
                            .and_then(|table| next_image(table, state, i + 1))
                            .map(|(index, _, _)| index)
                    };
                    break;
                }
                if cancel && menu.page == Page::Title {
                    menu.hidden = !menu.hidden;
                    menu.hover = None;
                    break;
                }
                let Some(target) = (if cancel {
                    Some(if menu.page == Page::Extras {
                        Target::Home
                    } else {
                        Target::Back
                    })
                } else {
                    menu.hover
                }) else {
                    continue;
                };
                if menu.page == Page::Title {
                    self.music.omega_system_sound(
                        &self.game.root,
                        b"sys_title",
                        &self.shared.services.cancelled,
                    )?;
                    let blackout = matches!(target, Target::Item(0 | 4));
                    if blackout {
                        self.music.omega_command(
                            &self.game.root,
                            system_omega::audio::Command::FadeMusic(3000),
                            state,
                            false,
                            &self.shared.audio,
                            &self.shared.services.cancelled,
                        )?;
                    }
                    if state.overlay_enabled() {
                        let mut confirmation = system_omega::title::Confirmation::default();
                        let mut last = confirmation.layers();
                        loop {
                            let Some((ms, input)) = self.tick(&mut carry)? else {
                                return Ok(Destination::Exit);
                            };
                            let done =
                                confirmation.advance(ms, crate::movie::skip(&input), blackout);
                            if last != confirmation.layers() {
                                menu.confirmation = Some(confirmation);
                                self.publish(Some(renderer.omega_title(menu, state, end)?))?;
                                last = confirmation.layers();
                            }
                            if done {
                                break;
                            }
                        }
                        menu.confirmation = None;
                    }
                }
                match (menu.page, target) {
                    (Page::Title, Target::Item(0 | 4)) => {
                        self.music.stop(&self.shared.audio)?;
                        return Ok(if target == Target::Item(0) {
                            Destination::Start
                        } else {
                            Destination::Exit
                        });
                    }
                    (Page::Title, Target::Item(1)) => {
                        if let Some(id) =
                            self.omega_slots(renderer, state, false, encoding_rs::SHIFT_JIS)?
                        {
                            return Ok(Destination::Load(u32::from(id)));
                        }
                    }
                    (Page::Title, Target::Item(2)) => self.omega_settings(renderer, state)?,
                    (Page::Title, Target::Item(3)) => menu.page = Page::Extras,
                    (Page::Extras, Target::Item(i)) => {
                        menu.page = PAGES[i];
                        if menu.page == Page::Cg && gallery.is_none() {
                            gallery =
                                Some(Gallery::load(&self.game.root).map_err(|e| e.to_string())?);
                        }
                    }
                    (_, Target::Home | Target::Back) => {
                        if menu.page == Page::Music {
                            self.music.play(
                                &self.game.root,
                                Dialect::O1,
                                theme,
                                true,
                                &self.shared.audio,
                                &self.shared.services.cancelled,
                            )?;
                        }
                        if menu.page == Page::Voice {
                            self.music.advance();
                        }
                        menu = Menu {
                            page: if target == Target::Home {
                                Page::Title
                            } else {
                                Page::Extras
                            },
                            ..Default::default()
                        };
                    }
                    (Page::Cg, Target::Page(p)) => menu.cg_page = p,
                    (Page::Cg, Target::Item(i)) => {
                        let index = menu.cg_page * 100 + i * 10;
                        menu.cg = gallery
                            .as_ref()
                            .and_then(|table| next_image(table, state, index))
                            .map(|(index, _, _)| index);
                    }
                    (Page::Music, _) => {
                        menu.move_track(target);
                        if let Some(i) = menu.music
                            && menu.playing
                        {
                            self.music.play(
                                &self.game.root,
                                Dialect::O1,
                                TRACKS[i],
                                true,
                                &self.shared.audio,
                                &self.shared.services.cancelled,
                            )?;
                        } else {
                            self.music.stop(&self.shared.audio)?;
                        }
                    }
                    (Page::Voice, Target::Item(i)) => {
                        self.music.omega_command(
                            &self.game.root,
                            system_omega::audio::Command::Voice(VOICES[i]),
                            state,
                            false,
                            &self.shared.audio,
                            &self.shared.services.cancelled,
                        )?;
                    }
                    (Page::Comic, Target::Item(i)) => {
                        menu.comic = Some(i);
                        menu.panel = 0;
                    }
                    (Page::Comic, Target::Previous) => menu.panel = menu.panel.saturating_sub(1),
                    (Page::Comic, Target::Next) => menu.panel = (menu.panel + 1).min(3),
                    _ => continue,
                }
                menu.hover = None;
                previous = None;
                break;
            }
        }
    }

    pub(in crate::session) fn omega_settings(
        &mut self,
        renderer: &mut Renderer,
        state: &mut State,
    ) -> Result<(), String> {
        let mut panel = Panel::default();
        let mut carry = 0;
        let mut drag = None;
        let mut preview = None;
        let mut dirty = true;
        let mut x = 0.;
        self.pump.reset_clock();
        'settings: loop {
            if dirty {
                self.publish(Some(renderer.omega_settings(state, panel)?))?;
                dirty = false;
            }
            let Some((_, events)) = self.tick(&mut carry)? else {
                break;
            };
            for event in events {
                let hit = match event {
                    RuntimeEvent::PointerMove { x: px, y } => {
                        x = px;
                        let old = panel.hover;
                        panel.point(x, y);
                        dirty |= old != panel.hover;
                        drag.map(Hit::Slider)
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    } => panel.hover,
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Released,
                    } => {
                        drag = None;
                        None
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => Some(Hit::Back),
                    _ => None,
                };
                let Some(hit) = hit else {
                    continue;
                };
                match hit {
                    Hit::Back if !panel.voices => break 'settings,
                    Hit::Back | Hit::Voice => {
                        if preview.take().is_some() {
                            self.music.advance();
                        }
                        panel = Panel {
                            voices: !panel.voices,
                            hover: None,
                        };
                        drag = None;
                    }
                    Hit::Reset => panel.reset(state),
                    Hit::Slider(i) => {
                        drag = Some(i);
                        panel.set_slider(state, i, x);
                    }
                    Hit::Switch(i, value) => {
                        if i == 3 {
                            let id = self.shared.window_id.fetch_add(1, Ordering::Relaxed);
                            let request =
                                shinki_emu_sdk::runtime::WindowCommand::SetFullscreen(value);
                            if shinki_emu_sdk::native::window_request(
                                &self.shared.services,
                                id,
                                &request,
                            )
                            .is_err()
                            {
                                continue;
                            }
                        }
                        panel.set_switch(state, i, value);
                    }
                    Hit::Sample(i) => {
                        self.music.omega_preview(
                            &self.game.root,
                            state,
                            i,
                            &self.shared.services.cancelled,
                        )?;
                        preview = Some(i);
                    }
                }
                self.music.omega_gains(state, &[]);
                if let Some(i) = preview {
                    self.music.voice_volume(state.preview(i).1);
                }
                dirty = true;
            }
        }
        if self.storage.writable && !self.shared.services.is_cancelled() {
            state
                .persist(&self.storage.directory)
                .map_err(|e| format!("Omega settings: {e}"))?;
        }
        self.pump.reset_clock();
        Ok(())
    }
}
