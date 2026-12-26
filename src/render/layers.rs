use super::*;
use system_epsilon::layers::Command;

#[path = "../calendar.rs"]
pub(crate) mod calendar;
#[path = "game_over.rs"]
pub(crate) mod game_over;
#[path = "transitions.rs"]
mod transitions;
use transitions::Transition;

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
const BACKDROP: &str = "layer/front.bmp";

#[path = "actor_icons.rs"]
mod actor_icons;
#[path = "actor_motion.rs"]
mod actor_motion;

struct Actor {
    name: Vec<u8>,
    body: TextureFrame,
    face: Option<(TextureFrame, RectI)>,
}

pub(super) struct Planes {
    pub(super) front: TextureFrame,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) record: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) front_plan: Option<gpu::Snapshot>,
    #[cfg(not(target_arch = "wasm32"))]
    pending_plan: Option<gpu::Snapshot>,
    #[cfg(not(target_arch = "wasm32"))]
    base_plan: Option<gpu::Snapshot>,
    pending: Option<TextureFrame>,
    empty_source: bool,
    empty_actors: [bool; 15],
    pub(super) base: Option<TextureFrame>,
    secondary: Option<TextureFrame>,
    actors: [Option<Actor>; 15],
    placement: [Option<[i16; 2]>; 15],
    bmp: Option<Archive>,
    chara: Option<Archive>,
    day: u8,
    transition: Option<Transition>,
    motion: actor_motion::ActorMotion,
    icons: actor_icons::ActorIcons,
    actor_ns: u64,
}

fn solid(width: u32, height: u32, color: [u8; 4]) -> TextureFrame {
    TextureFrame::from_vec(width, height, color.repeat((width * height) as usize)).unwrap()
}

fn rect(frame: &TextureFrame) -> RectI {
    RectI::new(0, 0, frame.width, frame.height)
}

fn screen() -> RectI {
    RectI::new(0, 0, WIDTH, HEIGHT)
}

// Raw layer transfers ignore coverage. Actor and UI operations instead use
// the reserved BI_RGB byte. Clip source and destination together.
fn blit(pixels: &mut [u8], width: u32, at: [i32; 2], src: &TextureFrame, crop: RectI, alpha: bool) {
    let [dx, dy] = at;
    let height = pixels.len() / (width as usize * 4);
    let left = 0.max(-dx).max(-crop.x);
    let top = 0.max(-dy).max(-crop.y);
    let right = (crop.width as i32)
        .min(width as i32 - dx)
        .min(src.width as i32 - crop.x);
    let bottom = (crop.height as i32)
        .min(height as i32 - dy)
        .min(src.height as i32 - crop.y);
    if left >= right {
        return;
    }
    let count = (right - left) as usize * 4;
    for y in top..bottom {
        let d = ((dy + y) as usize * width as usize + (dx + left) as usize) * 4;
        let s = ((crop.y + y) as usize * src.width as usize + (crop.x + left) as usize) * 4;
        let dst = &mut pixels[d..d + count];
        let source = &src.rgba8.as_slice()[s..s + count];
        if !alpha {
            dst.copy_from_slice(source);
            continue;
        }
        for (out, pixel) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<4>().0)
        {
            let a = u32::from(pixel[3]);
            for c in 0..3 {
                out[c] = ((u32::from(out[c]) * (255 - a) + u32::from(pixel[c]) * a) / 255) as u8;
            }
            out[3] = 255;
        }
    }
}

fn viewport(src: &TextureFrame, x: i32, y: i32) -> TextureFrame {
    if x == 0 && y == 0 && rect(src) == screen() {
        return src.clone();
    }
    let mut rgba = BLACK.repeat((WIDTH * HEIGHT) as usize);
    blit(
        &mut rgba,
        WIDTH,
        [0, 0],
        src,
        RectI::new(x, y, WIDTH, HEIGHT),
        false,
    );
    TextureFrame::from_vec(WIDTH, HEIGHT, rgba).unwrap()
}

impl Planes {
    pub(super) fn new(size: Extent) -> Self {
        Self {
            front: solid(size.width, size.height, BLACK),
            #[cfg(not(target_arch = "wasm32"))]
            record: false,
            #[cfg(not(target_arch = "wasm32"))]
            front_plan: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_plan: None,
            #[cfg(not(target_arch = "wasm32"))]
            base_plan: None,
            pending: None,
            empty_source: false,
            empty_actors: [false; 15],
            base: None,
            secondary: None,
            actors: Default::default(),
            placement: Default::default(),
            bmp: None,
            chara: None,
            day: 0,
            transition: None,
            motion: Default::default(),
            icons: Default::default(),
            actor_ns: 0,
        }
    }

    pub(super) fn backdrop(&self) -> Vec<SceneCommand> {
        let mut commands = vec![
            SceneCommand::clear(BLACK),
            SceneCommand::UploadTexture {
                resource_id: BACKDROP.into(),
                frame: self.front.clone(),
            },
        ];
        sprite(&mut commands, BACKDROP, rect(&self.front), 0, 0);
        self.motion_sprites(&mut commands);
        self.icons.append(&mut commands);
        commands
    }

    fn layer(&self, index: u8) -> Result<&TextureFrame, String> {
        match index {
            0 => Some(&self.front),
            1 => self.pending.as_ref(),
            2 => self.secondary.as_ref(),
            _ => None,
        }
        .ok_or_else(|| format!("missing Epsilon layer {index}"))
    }

    fn replace(&mut self, index: u8, frame: TextureFrame) -> Result<(), String> {
        match index {
            0 => self.front = frame,
            1 => {
                self.empty_source = false;
                self.pending = Some(frame);
            }
            2 => self.secondary = Some(frame),
            _ => return Err(format!("unsupported Epsilon layer {index}")),
        }
        Ok(())
    }

    fn background(&mut self, layer: u8, frame: TextureFrame) -> Result<(), String> {
        if layer == 1 {
            self.base = Some(viewport(&frame, 0, 0));
        }
        self.replace(layer, frame)
    }

    fn place(&mut self, layer: u8, cell: u8, center: i16, top: i16) -> Result<(), String> {
        // 40BEF0 reports both extents as zero on an opened but empty object.
        // This is distinct from placing a layer that has never been loaded.
        if self.empty_actors.get(usize::from(layer)) == Some(&true) {
            self.placement[usize::from(layer)] = Some([center, top]);
            return Ok(());
        }
        let actor = self
            .actors
            .get(usize::from(layer))
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("missing Epsilon character {layer}"))?;
        let dst = self.pending.as_mut().ok_or("missing Epsilon layer 1")?;
        let x = i32::from(center) - actor.body.width as i32 / 2;
        let y = i32::from(top);
        let face = if let Some((sheet, grid)) = &actor.face {
            let crop = RectI::new(
                i32::from(cell % 5) * grid.width as i32,
                i32::from(cell / 5) * grid.height as i32,
                grid.width,
                grid.height,
            );
            if crop.y >= sheet.height as i32 {
                return Err(format!("E2 face cell {cell} outside sheet"));
            }
            Some((sheet, crop, [x + grid.x, y + grid.y]))
        } else if cell != 0 {
            return Err("face cell without sheet".into());
        } else {
            None
        };
        #[cfg(not(target_arch = "wasm32"))]
        let plan = self
            .pending_plan
            .take()
            .and_then(|snapshot| snapshot.take_for(dst));
        let pixels = dst.rgba8.make_mut_for_update();
        blit(
            pixels,
            dst.width,
            [x, y],
            &actor.body,
            rect(&actor.body),
            true,
        );
        self.placement[usize::from(layer)] = Some([center, top]);
        if let Some((sheet, crop, at)) = face {
            blit(pixels, dst.width, at, sheet, crop, true);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut plan) = plan {
            plan.sprite(
                &actor.body,
                None,
                RectI::new(x, y, actor.body.width, actor.body.height),
                1.,
                BlendMode::Alpha,
            );
            if let Some((sheet, crop, [left, top])) = face {
                plan.sprite(
                    sheet,
                    Some(crop),
                    RectI::new(left, top, crop.width, crop.height),
                    1.,
                    BlendMode::Alpha,
                );
            }
            self.pending_plan = Some(plan.bind(dst));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Notice {
    sheet: Option<TextureFrame>,
    elapsed: u64,
    base: Option<Arc<Vec<u8>>>,
    generation: u64,
}

impl Notice {
    // 48FD23 and 49040C both truncate elapsed*180/400 before taking sine.
    fn opacity(ns: u64) -> Option<u8> {
        let ms = ns / 1_000_000;
        if ms >= 400 {
            return None;
        }
        Some((((ms * 180 / 400) as f64).to_radians().sin() * 254.0) as u8)
    }

    fn composite(sheet: &TextureFrame, source: &[u8], alpha: u8) -> Vec<u8> {
        let mut output = source.to_vec();
        for y in 0..62usize {
            let offset = ((400 + y) * 800 + 728) * 4;
            let start = (y * sheet.width as usize + 536) * 4;
            let row = &sheet.rgba8.as_slice()[start..start + 64 * 4];
            // Native submits the same overlay twice at 48FDDB and 48FE25.
            for _ in 0..2 {
                for (pixel, src) in output[offset..offset + 64 * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(row.as_chunks::<4>().0)
                {
                    transitions::mix(
                        pixel,
                        src,
                        ((u16::from(src[3]) * u16::from(alpha)) / 255) as u8,
                    );
                }
            }
        }
        output
    }
}

pub(super) fn bitmap(mut input: impl Read) -> io::Result<TextureFrame> {
    let mut header = [0; 54];
    input.read_exact(&mut header)?;
    let width = u32::from_le_bytes(header[18..22].try_into().unwrap());
    let height = u32::from_le_bytes(header[22..26].try_into().unwrap());
    surface(header.as_slice().chain(input), width, height, false)
}

impl Renderer {
    pub(super) fn bitmap(&mut self, folder: &str, name: &[u8]) -> Result<TextureFrame, String> {
        self.lookup_bitmap(folder, name)?
            .ok_or_else(|| format!("missing {folder} bitmap"))
    }

    fn lookup_bitmap(&mut self, folder: &str, name: &[u8]) -> Result<Option<TextureFrame>, String> {
        let name = std::str::from_utf8(name).map_err(|_| "non-ASCII bitmap name")?;
        if !name.is_ascii()
            || name.len() <= 4
            || !name[name.len() - 4..].eq_ignore_ascii_case(".bmp")
            || name.contains(['/', '\\', ':', '\0'])
            || name.starts_with('.')
        {
            return Err("invalid Epsilon bitmap name".into());
        }
        let mut key = format!("{folder}/{name}");
        key.make_ascii_lowercase();
        if let Some(texture) = self.textures.get(&key) {
            return Ok(Some(texture));
        }
        let texture = match self.dialect {
            Dialect::E1 | Dialect::E2 => {
                let bank = match folder {
                    "bmp" => &mut self.planes.bmp,
                    "chara" => &mut self.planes.chara,
                    "system" => &mut self.system,
                    _ => return Err("unknown Epsilon image archive".into()),
                };
                let archive = match bank {
                    Some(archive) => archive,
                    None => bank.insert(
                        Archive::open_images(&self.root, &format!("{folder}.dat"))
                            .map_err(|_| format!("cannot open {folder}.dat"))?,
                    ),
                };
                match archive.entry(name.as_bytes()) {
                    Ok(input) => bitmap(io::BufReader::new(input)),
                    Err(e) => {
                        if e.kind() == io::ErrorKind::NotFound
                            && archive
                                .lookup(&key.as_bytes()[folder.len() + 1..])
                                .is_none()
                        {
                            return Ok(None);
                        }
                        Err(e)
                    }
                }
            }
            Dialect::O1 => return Err("not an Epsilon bitmap".into()),
        }
        .map_err(|_| format!("unavailable or invalid {folder} bitmap"))?;
        self.textures
            .insert(key, texture.clone())
            .map_err(|e| e.to_string())?;
        Ok(Some(texture))
    }

    fn framed(
        &mut self,
        image: &TextureFrame,
        #[cfg(not(target_arch = "wasm32"))] mut plan: Option<&mut gpu::Plan>,
    ) -> Result<TextureFrame, String> {
        let band = self.bitmap("system", b"obi.bmp")?;
        let mut pixels = image.rgba8.as_slice().to_vec();
        let mut overlay = |frame: &TextureFrame, at: [i32; 2], crop: RectI| {
            blit(&mut pixels, image.width, at, frame, crop, true);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(plan) = plan.as_deref_mut() {
                plan.sprite(
                    frame,
                    Some(crop),
                    RectI::new(at[0], at[1], crop.width, crop.height),
                    1.,
                    BlendMode::Alpha,
                );
            }
        };
        overlay(&band, [0, 0], rect(&band));
        if (1..30).contains(&self.planes.day) {
            let day = i32::from(self.planes.day - 1);
            let large = self.bitmap("system", b"day.bmp")?;
            let small = self.bitmap("system", b"day2.bmp")?;
            overlay(
                &large,
                [6, 16],
                RectI::new(day / 10 * 150, day % 10 * 30, 150, 30),
            );
            overlay(&small, [20, 45], RectI::new(0, day * 12, 65, 12));
        }
        TextureFrame::from_vec(image.width, image.height, pixels).map_err(|e| e.to_string())
    }

    pub(crate) fn window_mode(&self) -> u8 {
        self.window
    }

    pub(crate) fn set_day(&mut self, day: u8) {
        self.planes.day = day;
    }

    pub(crate) fn clear_epsilon_cast(&mut self) {
        // 46CFC0 also clears 10 preloads and 15 character records.
        let range = if self.dialect == Dialect::E1 {
            self.slots.fill(None);
            // 46CFC0 clears the 71 timer at this+516 even in replay.
            self.cancel_notice();
            self.planes.motion = Default::default();
            self.planes.icons = Default::default();
            0..15
        } else {
            2..10
        };
        for actor in &mut self.planes.actors[range.clone()] {
            *actor = None;
        }
        self.planes.placement[range.clone()].fill(None);
        self.planes.empty_actors[range].fill(false);
    }

    pub(crate) fn text_cursor(&self, line: &[u8]) -> Result<(i16, i16, u8), &'static str> {
        let (x, y, count) = if self.dialect == Dialect::E1 && self.window != 1 {
            system_epsilon::backlog::e1_dialogue_cursor(line)?
        } else if self.window == 0 {
            system_epsilon::backlog::dialogue_cursor(line)?
        } else {
            let (x, y) = self.vertical_end;
            let origin = if self.dialect == Dialect::E1 {
                680
            } else {
                712
            };
            (x as i16, y as i16, ((origin - x) / 42).clamp(0, 255) as u8)
        };
        // 44D9E0 has separate instant and timed paths. Equal coordinates
        // do not imply equal +6442 values in a loaded record.
        Ok((x, y, self.saved_line_count.unwrap_or(count)))
    }

    pub(crate) fn restore_front(
        &mut self,
        slot: &system_epsilon::save::Slot,
    ) -> Result<(), String> {
        if self.dialect != Dialect::E2 || slot.revision() != system_epsilon::Revision::E2 {
            return Err("incompatible saved surface".into());
        }
        let mut pixels = slot.image().to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        self.planes.front =
            TextureFrame::from_vec(WIDTH, HEIGHT, pixels).map_err(|e| e.to_string())?;
        for (i, position) in self.planes.placement.iter_mut().enumerate().skip(2) {
            if self.planes.actors[i].is_some() {
                let saved = slot.layer(i).map_err(|_| "invalid saved actor position")?;
                *position = Some(saved.words.map(|v| v as i16));
            }
        }
        self.window = slot.window();
        self.restore_text_cursor(slot);
        Ok(())
    }

    pub(crate) fn restore_text_cursor(&mut self, slot: &system_epsilon::save::Slot) {
        let (x, y, count) = slot.text_cursor();
        self.saved_line_count = Some(count);
        self.drawing_region = slot.drawing_region();
        if self.window != 0 {
            self.vertical_end = (i32::from(x), i32::from(y));
        }
    }

    pub(crate) fn front_pixels(&self) -> &[u8] {
        self.planes.front.rgba8.as_slice()
    }

    pub(crate) fn end_card(&mut self, white: bool) {
        self.planes.front = solid(WIDTH, HEIGHT, if white { [255; 4] } else { BLACK });
    }

    pub(crate) fn omega_flash(
        &self,
        flash: system_omega::scene::Flash,
        elapsed: u64,
    ) -> Arc<Vec<u8>> {
        let alpha = flash.alpha(elapsed);
        let mut pixels = self.front_pixels().to_vec();
        if alpha != 0 {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                transitions::mix(pixel, &flash.color, alpha);
            }
        }
        Arc::new(pixels)
    }

    pub(crate) fn fade_page(&self, source: &[u8], elapsed: u32, duration: u32) -> Arc<Vec<u8>> {
        if elapsed >= duration {
            return self.current_frame();
        }
        let alpha = (u64::from(elapsed) * 255 / u64::from(duration)) as u8;
        let mut pixels = source.to_vec();
        for (out, next) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.front_pixels().as_chunks::<4>().0)
        {
            transitions::mix(out, next, alpha);
        }
        Arc::new(pixels)
    }

    pub(crate) fn current_frame(&self) -> Arc<Vec<u8>> {
        let pixels = Arc::new(self.planes.front.rgba8.as_slice().to_vec());
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(gpu) = &self.gpu {
            gpu.current(&pixels, self.planes.front_plan.as_ref(), &self.planes.front);
        }
        pixels
    }

    pub(crate) fn cancel_notice(&mut self) {
        self.notice = None;
    }

    // A later decorative pass does not replace an earlier pass's clean
    // source. Real scene and menu publications still invalidate both.
    pub(crate) fn follow_overlay(&mut self, from: u64, to: u64) {
        if let Some(notice) = &mut self.notice
            && notice.generation == from
        {
            notice.generation = to;
        }
        if let Some(shake) = &mut self.shake {
            shake.follow_overlay(from, to);
        }
    }

    pub(crate) fn notice_frame(
        &mut self,
        delta: u64,
        generation: u64,
        frame: impl FnOnce() -> Option<Arc<Vec<u8>>>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        let Some(mut notice) = self.notice.take() else {
            return Ok(None);
        };
        notice.elapsed = notice.elapsed.saturating_add(delta);
        if notice.generation != generation {
            notice.base = None;
        }
        let Some(alpha) = Notice::opacity(notice.elapsed) else {
            return Ok(notice.base);
        };
        // 48FCE0 returns before the sidebar pass in full-page and cursor-only modes.
        if matches!(self.window, 1 | 2) {
            let base = notice.base.take();
            self.notice = Some(notice);
            return Ok(base);
        }
        if alpha == 0 && notice.base.is_none() {
            self.notice = Some(notice);
            return Ok(None);
        }
        let Some(source) = notice.base.take().or_else(frame) else {
            self.notice = Some(notice);
            return Ok(None);
        };
        let sheet = match &notice.sheet {
            Some(sheet) => sheet,
            None => {
                let sheet = self.bitmap("system", b"window_p.bmp")?;
                if sheet.width < 600 || sheet.height < 62 {
                    return Err("invalid E1 notification sheet".into());
                }
                notice.sheet.insert(sheet)
            }
        };
        let pixels = Notice::composite(sheet, &source, alpha);
        notice.base = Some(source);
        notice.generation = generation.saturating_add(1);
        self.notice = Some(notice);
        Ok(Some(Arc::new(pixels)))
    }

    pub(crate) fn shake_frame(
        &mut self,
        delta: u64,
        generation: u64,
        frame: impl FnOnce() -> Option<Arc<Vec<u8>>>,
    ) -> Option<Arc<Vec<u8>>> {
        let shake = self.shake.as_mut()?;
        let (pixels, finished) = shake.tick(delta, generation, frame()?);
        if finished {
            self.shake = None;
        }
        Some(pixels)
    }

    pub(crate) fn layers(&mut self, command: Command<'_>) -> Result<Option<Arc<Vec<u8>>>, String> {
        if self.dialect == Dialect::O1 || self.planes.transition.is_some() {
            return Err("layer command outside idle Epsilon renderer".into());
        }
        match command {
            Command::Background {
                layer,
                framed,
                name,
            } => {
                let Some(mut frame) = self.lookup_bitmap("bmp", name)? else {
                    if self.dialect != Dialect::E2 || layer != 1 || framed {
                        return Err("missing background bitmap".into());
                    }
                    // 43F3DD replaces the object even if open failed. 43F48B
                    // allocates a fresh 800x600 restoration plane before blitting.
                    self.planes.pending = None;
                    self.planes.empty_source = true;
                    self.planes.base = Some(solid(WIDTH, HEIGHT, BLACK));
                    self.slots.fill(None);
                    return Ok(None);
                };
                #[cfg(not(target_arch = "wasm32"))]
                let mut plan = self.planes.record.then(|| gpu::Plan::background(&frame));
                if framed && self.dialect == Dialect::E2 {
                    frame = self.framed(
                        &frame,
                        #[cfg(not(target_arch = "wasm32"))]
                        plan.as_mut(),
                    )?;
                }
                self.planes.background(layer, frame)?;
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(plan) = plan {
                    match layer {
                        0 => self.planes.front_plan = Some(plan.bind(&self.planes.front)),
                        1 => {
                            self.planes.base_plan = self
                                .planes
                                .base
                                .as_ref()
                                .map(|image| plan.clone().bind(image));
                            self.planes.pending_plan =
                                self.planes.pending.as_ref().map(|image| plan.bind(image));
                        }
                        _ => {}
                    }
                }
                self.slots.fill(None);
            }
            Command::Restore { reload } => {
                self.slots.fill(None);
                let Some(base) = self.planes.base.clone() else {
                    return Ok(None);
                };
                self.planes.empty_source = false;
                self.planes.pending = Some(base.clone());
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.planes.pending_plan = self.planes.base_plan.clone();
                    if reload {
                        self.planes.front_plan = self.planes.base_plan.clone();
                    }
                }
                if reload {
                    self.planes.front = base;
                    return Ok(Some(self.current_frame()));
                }
            }
            Command::Character { layer, name } => {
                *self
                    .planes
                    .placement
                    .get_mut(usize::from(layer))
                    .ok_or("invalid actor layer")? = None;
                let idx = usize::from(layer);
                let body = self.lookup_bitmap("chara", name)?;
                let Some(body) = body else {
                    if self.dialect != Dialect::E2 {
                        return Err("missing character bitmap".into());
                    }
                    let mut file = name[..name.len() - 4].to_vec();
                    file.extend_from_slice(b"f.bmp");
                    if self.lookup_bitmap("chara", &file)?.is_some() {
                        return Err("face sheet without character".into());
                    }
                    self.planes.actors[idx] = None;
                    self.planes.empty_actors[idx] = true;
                    return Ok(None);
                };
                self.planes.empty_actors[idx] = false;
                let face = if self.dialect == Dialect::E2 {
                    let mut file = name[..name.len() - 4].to_vec();
                    file.extend_from_slice(b"f.bmp");
                    let sheet = self.bitmap("chara", &file)?;
                    let [x, y, w, h] = self
                        .e2_catalog()?
                        .face_grid(name)
                        .ok_or("unknown E2 character pose")?;
                    let grid = RectI::new(x.into(), y.into(), w as u32, h as u32);
                    Some((sheet, grid))
                } else {
                    None
                };
                *self
                    .planes
                    .actors
                    .get_mut(usize::from(layer))
                    .ok_or("invalid actor layer")? = Some(Actor {
                    body,
                    face,
                    name: name.to_vec(),
                });
            }
            Command::Place {
                layer,
                cell,
                center,
                top,
            } => self.planes.place(layer, cell, center, top)?,
            Command::ActorMotion(cmd) => self.actor_motion(cmd)?,
            Command::ActorIcon(cmd) => {
                let mut icons = std::mem::take(&mut self.planes.icons);
                let result = icons.apply(self, cmd, self.planes.actor_ns / 1_000_000);
                self.planes.icons = icons;
                result?;
            }
            Command::Notify => {
                // 477140 starts only the clock; 48FCE0 selects the active
                // window sheet when the first visible frame is composed.
                self.notice.get_or_insert_default().elapsed = 0;
            }
            // 4405E0 restores the message rectangle from the clean front plane.
            // Text here is composited only into the published frame.
            Command::HideDialogue => {
                self.reset_vertical();
                return Ok(Some(self.current_frame()));
            }
            Command::Expression {
                layer,
                cell,
                duration,
            } => {
                let [center, _] = self.planes.placement[usize::from(layer)]
                    .ok_or("icon before character placement")?;
                let actor = self.planes.actors[usize::from(layer)]
                    .as_ref()
                    .ok_or("missing icon actor")?;
                let [x, y] = self
                    .e2_catalog()?
                    .icon(&actor.name, cell)
                    .ok_or("invalid actor icon anchor")?;
                let origin = [i32::from(center) - actor.body.width as i32 / 2 + x, y];
                let sheet = self.bitmap("system", b"t_icon.bmp")?;
                self.planes.transition = Some(Transition::icon(sheet, origin, cell, duration)?);
                if duration == 0 {
                    return self.transition(0).map(Some);
                }
            }
            Command::PageOverlay => {
                let window = self.bitmap("system", b"window2_w.bmp")?;
                let dst = self
                    .planes
                    .pending
                    .as_mut()
                    .ok_or("window without prepared scene")?;
                self.planes.base = Some(dst.clone());
                #[cfg(not(target_arch = "wasm32"))]
                let plan = {
                    self.planes.base_plan = self.planes.pending_plan.clone();
                    self.planes
                        .pending_plan
                        .take()
                        .and_then(|snapshot| snapshot.take_for(dst))
                };
                blit(
                    dst.rgba8.make_mut_for_update(),
                    dst.width,
                    [0, 0],
                    &window,
                    rect(&window),
                    true,
                );
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(mut plan) = plan {
                    plan.sprite(&window, None, rect(&window), 1., BlendMode::Alpha);
                    self.planes.pending_plan = Some(plan.bind(dst));
                }
            }
            Command::ClearPage => {
                self.reset_vertical();
                let mut commands = self.planes.backdrop();
                self.page_window(&mut commands)?;
                return self.capture(commands).map(Some);
            }
            Command::RotatePage(degrees) => {
                self.planes.pending = Some(solid(WIDTH, HEIGHT, BLACK));
                self.page_angle = Some(degrees);
            }
            Command::Shake {
                direction,
                repeat,
                amplitude,
                period,
            } => {
                self.shake = Some(shake::Shake::new(direction, repeat, amplitude, period));
            }
            Command::StopShake => {
                self.page_angle = None;
                if let Some(shake) = self.shake.as_mut() {
                    shake.stop();
                }
            }
            Command::Allocate {
                layer,
                width,
                height,
            } => {
                self.planes
                    .background(layer, solid(width.into(), height.into(), BLACK))?;
            }
            Command::Fill { layer, color } => {
                let [b, g, r, _] = color.to_le_bytes();
                self.planes
                    .background(layer, solid(WIDTH, HEIGHT, [r, g, b, 255]))?;
            }
            Command::Tint { alpha, rgb } => {
                if let Some(dst) = &mut self.planes.pending {
                    for pixel in dst.rgba8.make_mut_for_update().as_chunks_mut::<4>().0 {
                        transitions::mix(pixel, &rgb, alpha);
                    }
                }
            }
            Command::Copy {
                destination,
                at,
                source,
                origin,
                size,
            } => {
                let src = self.planes.layer(source)?;
                let dst = self.planes.layer(destination)?;
                if size.iter().any(|&n| n <= 0) {
                    return Err("invalid copy extent".into());
                }
                let crop = RectI::new(
                    origin[0].into(),
                    origin[1].into(),
                    size[0] as u32,
                    size[1] as u32,
                );
                let mut pixels = dst.rgba8.as_slice().to_vec();
                blit(&mut pixels, dst.width, at.map(i32::from), src, crop, false);
                let frame = TextureFrame::from_vec(dst.width, dst.height, pixels).unwrap();
                self.planes.replace(destination, frame)?;
            }
            Command::Preload { slot, name } => {
                let frame = self.bitmap("bmp", name)?;
                *self
                    .slots
                    .get_mut(usize::from(slot))
                    .ok_or("invalid preload slot")? = Some(frame);
            }
            Command::Present { .. } | Command::Pulse { .. } | Command::Pan { .. } => {
                return self.start_transition(command);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "layer_tests.rs"]
mod tests;

#[test]
fn e1_transfer_drops_notice_and_preloads_but_preserves_front() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
    renderer.planes.front = solid(WIDTH, HEIGHT, [13, 24, 35, 255]);
    renderer.planes.placement[14] = Some([400, 12]);
    renderer.slots[9] = Some(solid(1, 1, BLACK));
    renderer.layers(Command::Notify).unwrap();
    assert!(
        renderer
            .notice_frame(0, 0, || panic!("zero opacity"))
            .unwrap()
            .is_none()
    );
    renderer.clear_epsilon_cast();
    assert!(
        renderer
            .notice_frame(1, 0, || panic!("stale previous script frame requested"))
            .unwrap()
            .is_none()
    );
    assert!(renderer.slots[9].is_none());
    assert_eq!(renderer.planes.placement[14], None);
    assert_eq!(&renderer.front_pixels()[..4], &[13, 24, 35, 255]);
}

#[test]
fn e1_elapsed_notice_does_not_restore_a_replaced_frame() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
    renderer.notice = Some(Notice {
        sheet: Some(solid(600, 62, [255; 4])),
        ..Default::default()
    });
    let base = renderer.current_frame();
    let peak = renderer
        .notice_frame(200_000_000, 7, || Some(base.clone()))
        .unwrap()
        .unwrap();
    assert_ne!(peak[(400 * 800 + 728) * 4], base[(400 * 800 + 728) * 4]);
    assert!(
        renderer
            .notice_frame(200_000_000, 9, || panic!("already expired"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn e1_non_sidebar_modes_age_notice_without_loading_sidebar() {
    for mode in [1, 2] {
        let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
        renderer.window = mode;
        renderer.layers(Command::Notify).unwrap();
        assert!(
            renderer
                .notice_frame(200_000_000, 1, || panic!("hidden sidebar"))
                .unwrap()
                .is_none()
        );
        renderer.window = 0;
        assert!(
            renderer
                .notice_frame(200_000_000, 2, || panic!("expired notice"))
                .unwrap()
                .is_none()
        );
        assert!(renderer.notice.is_none());
    }
}

impl Renderer {
    pub(crate) fn e1_wait_cursor(
        &mut self,
        base: &TextureFrame,
        frame: system_epsilon::cursor::E1Frame,
    ) -> Result<Arc<Vec<u8>>, String> {
        use system_epsilon::cursor::E1Frame;
        let mut pixels = base.rgba8.as_slice().to_vec();
        match frame {
            E1Frame::Hidden => {}
            E1Frame::Page(i) => {
                let sheet = self.bitmap("system", b"click_wait03.bmp")?;
                if sheet.width < 140 || sheet.height < 18 {
                    return Err("invalid E1 vertical wait sheet".into());
                }
                let (x, y) = self.vertical_end;
                blit(
                    &mut pixels,
                    WIDTH,
                    [x + 36, y + 26],
                    &sheet,
                    RectI::new(i32::from(i) * 28, 0, 28, 18),
                    true,
                );
            }
            E1Frame::Segments(levels) => {
                let sheet = self.bitmap("system", b"c_wait.bmp")?;
                if sheet.width < 480 || sheet.height < 60 {
                    return Err("invalid E1 wait sheet".into());
                }
                for (i, gain) in levels.into_iter().enumerate() {
                    if gain == 0 {
                        break;
                    }
                    for row in 0..60 {
                        let from = (row * sheet.width as usize + 60 * i) * 4;
                        let to = ((540 + row) * WIDTH as usize + 658) * 4;
                        let src = &sheet.rgba8.as_slice()[from..from + 240];
                        for (s, d) in src
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(pixels[to..to + 240].as_chunks_mut::<4>().0.iter_mut())
                        {
                            for ch in 0..3 {
                                let weighted = (u32::from(s[ch]) * u32::from(s[3])) >> 8;
                                d[ch] = (u32::from(d[ch]) + ((weighted * u32::from(gain)) >> 8))
                                    .min(255) as u8;
                            }
                        }
                    }
                }
            }
        }
        Ok(Arc::new(pixels))
    }
}

#[test]
fn e1_wait_blends_segments_and_positions_page_frame() {
    use system_epsilon::cursor::E1Frame;
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
    let base = solid(800, 600, BLACK);
    renderer
        .textures
        .insert(
            "system/c_wait.bmp".into(),
            solid(480, 60, [128, 32, 0, 255]),
        )
        .unwrap();
    let pixels = renderer
        .e1_wait_cursor(&base, E1Frame::Segments([508, 0, 0, 0, 0, 0, 0, 0]))
        .unwrap();
    let p = (540 * 800 + 658) * 4;
    assert_eq!(&pixels[p..p + 4], &[252, 61, 0, 255]);
    assert_eq!(pixels[p - 4], 0);
    renderer
        .textures
        .insert("system/click_wait03.bmp".into(), solid(140, 20, [255; 4]))
        .unwrap();
    renderer.vertical_end = (600, 50);
    let pixels = renderer.e1_wait_cursor(&base, E1Frame::Page(4)).unwrap();
    let p = (76 * 800 + 636) * 4;
    assert_eq!(pixels[p], 255);
    assert_eq!(pixels[p + 28 * 4], 0);
    assert_eq!(pixels[p + 18 * 3200], 0);
}

#[test]
fn e1_notice_does_not_bake_cursor_or_shake_into_restored_pixels() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
    let base = renderer.current_frame();
    renderer.notice = Some(Notice {
        sheet: Some(solid(600, 62, [255; 4])),
        ..Default::default()
    });
    renderer.shake = Some(shake::Shake::new(0, false, 4, 200));
    let notice = renderer
        .notice_frame(200_000_000, 2, || Some(base.clone()))
        .unwrap()
        .unwrap();
    let shaken = renderer
        .shake_frame(50_000_000, 3, || Some(notice.clone()))
        .unwrap();
    renderer.follow_overlay(3, 4);
    renderer.follow_overlay(4, 5);
    let mut cursor = shaken.as_ref().clone();
    cursor[0] = 123;
    let clean = renderer
        .shake_frame(150_000_000, 5, || Some(Arc::new(cursor)))
        .unwrap();
    assert!(Arc::ptr_eq(&clean, &notice));
    renderer.follow_overlay(5, 6);
    let restored = renderer
        .notice_frame(200_000_000, 6, || panic!("unexpected recapture"))
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&restored, &base));
}
