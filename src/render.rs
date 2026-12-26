//! Epsilon and Omega layer composition and script text.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod gpu;
mod layers;
pub(crate) mod omega_slots;
mod omega_title;
pub(crate) use layers::calendar::Calendar;
pub(crate) use layers::game_over::GameOver;
#[path = "narration.rs"]
pub(crate) mod narration;
mod shake;
use crate::{
    Archive,
    vm::{Dialect, Event},
};
use encoding_rs::{Encoding, GB18030, GBK};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, MediaError, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use roukaku_text::{
    CosmicTextLayoutProvider, FontBindingContext, LayoutConstraint, OverflowPolicy, TextDirection,
    TextLayoutConfig, TextLayoutRequest, TextRenderingPreset, TextRun, WrapPolicy,
};
use shinki_emu_abi::Extent;
use shinki_emu_sdk::{TextScene, TextSceneLayout, TextureCache, packaged_font};
use std::{
    fs,
    io::{self, Read},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
};
use system_epsilon::Scene;

pub(crate) fn extent(dialect: Dialect) -> Extent {
    // Full-screen system BMPs in both Epsilon samples; FLOWERS readme for Omega.
    let (width, height) = match dialect {
        Dialect::E1 | Dialect::E2 => (800, 600),
        Dialect::O1 => (1280, 720),
    };
    Extent { width, height }
}

const MARGIN: u32 = 32;
const LINE: u32 = 36;
const PROFILE: &str = "ig-text";

fn choice_row(dialect: Dialect, count: usize, index: usize) -> Option<RectI> {
    if index >= count {
        return None;
    }
    if dialect == Dialect::O1 {
        if count > system_omega::CHOICE_ORIGINS.len() {
            return None;
        }
        let (x, y) = system_omega::CHOICE_ORIGINS[index];
        return Some(RectI::new(x, y, 907, 74));
    }
    if dialect == Dialect::E2 {
        return (count <= system_epsilon::Revision::E2.choice_limit())
            .then(|| RectI::new(158, 140 + index as i32 * 100, 507, 71));
    }
    // E1 485F30 uses a separate origin for each option count.
    let top = [210, 170, 140, 118].get(count - 1)?;
    Some(RectI::new(157, top + 76 * index as i32, 507, 72))
}

pub(crate) fn choice_at(dialect: Dialect, count: usize, x: f32, y: f32) -> Option<usize> {
    choice_row(dialect, count, 0)?;
    (0..count).find(|&index| {
        let row = choice_row(dialect, count, index).unwrap();
        (row.x as f32..row.x as f32 + row.width as f32).contains(&x)
            && (row.y as f32..row.y as f32 + row.height as f32).contains(&y)
    })
}

fn local_font(chinese: bool) -> Result<roukaku_text::PackagedFont, String> {
    let windows = std::env::var_os("SystemRoot");
    let mut candidates = [
        ("msgothic.ttc", "MS Gothic", 0, "LicenseRef-Windows"),
        ("YuGothM.ttc", "Yu Gothic", 0, "LicenseRef-Windows"),
        ("msyh.ttc", "Microsoft YaHei", 0, "LicenseRef-Windows"),
        (
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            if chinese {
                "Noto Sans CJK SC"
            } else {
                "Noto Sans CJK JP"
            },
            if chinese { 2 } else { 0 },
            "OFL-1.1",
        ),
    ];
    if chinese {
        candidates.swap(0, 2);
    }
    for (file, family, face, license) in candidates {
        let path = if Path::new(file).is_absolute() {
            Path::new(file).to_owned()
        } else if let Some(root) = &windows {
            Path::new(root).join("Fonts").join(file)
        } else {
            continue;
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot read {family}: {error}")),
        };
        return packaged_font(
            "asset:/system/cjk",
            family,
            face,
            license,
            "cpu",
            PROFILE,
            bytes,
        )
        .map_err(|error| error.to_string());
    }
    #[cfg(ig_bundled_fonts)]
    {
        let (family, bytes) = if chinese {
            (
                "Noto Sans SC",
                include_bytes!(concat!(env!("OUT_DIR"), "/NotoSansSC-Variable.ttf")).as_slice(),
            )
        } else {
            (
                "Noto Sans JP",
                include_bytes!(concat!(env!("OUT_DIR"), "/NotoSansJP-Variable.ttf")).as_slice(),
            )
        };
        packaged_font(
            "asset:/bundled/cjk",
            family,
            0,
            "OFL-1.1",
            "cpu",
            PROFILE,
            bytes.to_vec(),
        )
        .map_err(|error| error.to_string())
    }
    #[cfg(not(ig_bundled_fonts))]
    Err("no supported local CJK font installed".into())
}

// Epsilon stores coverage in BI_RGB's reserved byte, which ordinary BMP
// readers discard. Native bottom-up BGR backgrounds have no alpha channel.
pub(crate) fn surface(
    mut input: impl Read,
    width: u32,
    height: u32,
    mask: bool,
) -> io::Result<TextureFrame> {
    let mut header = [0; 54];
    input.read_exact(&mut header)?;
    if &header[..2] != b"BM"
        || header[10..14] != 54u32.to_le_bytes()
        || header[14..18] != 40u32.to_le_bytes()
        || header[18..22] != width.to_le_bytes()
        || header[22..26] != height.to_le_bytes()
        || !(1..=2048).contains(&width)
        || !(1..=8192).contains(&height)
        || width * height > 2048 * 2048
        || !matches!(&header[26..34], [1, 0, 24 | 32, 0, 0, 0, 0, 0])
        || mask && header[28] != 32
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    for row in pixels.rchunks_exact_mut(stride) {
        if header[28] == 24 {
            input.read_exact(&mut row[..(width as usize * 3).next_multiple_of(4)])?;
            for x in (0..width as usize).rev() {
                let rgba = [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255];
                row[4 * x..4 * x + 4].copy_from_slice(&rgba);
            }
            continue;
        }
        input.read_exact(row)?;
        for pixel in row.as_chunks_mut::<4>().0 {
            if mask {
                pixel[..3].fill(255);
            } else {
                pixel.swap(0, 2);
            }
        }
    }
    TextureFrame::from_vec(width, height, pixels).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn sprite(commands: &mut Vec<SceneCommand>, name: &str, source: RectI, x: i32, y: i32) {
    commands.push(SceneCommand::Sprite {
        id: format!("{name}-{x}-{y}-{}", source.y),
        texture_id: name.into(),
        source: Some(source),
        destination: RectI::new(x, y, source.width, source.height),
        opacity: 1.0,
        blend: BlendMode::Alpha,
    });
}

pub(crate) struct Text {
    family: String,
    pub(crate) scene: TextScene,
    chinese: bool,
}

impl Text {
    pub(crate) fn new(chinese: bool) -> Result<Self, String> {
        let font = local_font(chinese)?;
        let family = font.family.clone();
        let provider = CosmicTextLayoutProvider::new(
            FontBindingContext {
                target: "cpu".into(),
                profile: PROFILE.into(),
                default_locale: if chinese { "zh-CN" } else { "ja-JP" }.into(),
            },
            vec![font],
            TextLayoutConfig::production_defaults(),
        )
        .map_err(|error| error.to_string())?;
        Ok(Self {
            family,
            scene: TextScene::new(provider),
            chinese,
        })
    }

    pub(crate) fn region(
        &self,
        bytes: &[u8],
        encoding: &'static Encoding,
        bounds: RectI,
    ) -> Result<TextSceneLayout, String> {
        let text = encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .ok_or_else(|| format!("invalid {} script text", encoding.name()))?;
        if text.trim().is_empty()
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n'))
        {
            return Err("empty or unsupported control text".into());
        }
        Ok(TextSceneLayout {
            request: TextLayoutRequest {
                key: format!("ig-{}", bounds.y),
                runs: vec![TextRun {
                    text: text.into_owned(),
                    language: if self.chinese { "zh-CN" } else { "ja-JP" }.into(),
                    script: Some(if self.chinese { "Hans" } else { "Jpan" }.into()),
                    direction: TextDirection::LeftToRight,
                    ruby: Vec::new(),
                    voice: None,
                }],
                constraint: LayoutConstraint {
                    rendering_preset: TextRenderingPreset::Modern,
                    raster_scale: 1.0,
                    max_width: bounds.width as f32,
                    max_height: None,
                    max_lines: None,
                    font_size: 26.0,
                    line_height: LINE as f32,
                    wrap: WrapPolicy::WordOrGlyph,
                    overflow: OverflowPolicy::Visible,
                },
                font_families: vec![self.family.clone()],
                features: Vec::new(),
            },
            translation: (bounds.x, bounds.y),
            rgba: [255; 4],
            outline: None,
        })
    }
}

const BLACK: [u8; 4] = [0, 0, 0, 255];

pub(crate) struct Renderer {
    root: PathBuf,
    dialect: Dialect,
    window: u8,
    planes: layers::Planes,
    choice_seen: [bool; 4],
    omega_portrait: Option<TextureFrame>,
    pub(crate) omega_overlay: Option<(TextureFrame, (i32, i32, u8))>,
    pub(crate) omega_motion: system_omega::motion::Motion,
    omega_alpha: u8,
    omega_vertical: bool,
    pub(crate) e1_window_alpha: u8,
    pub(crate) e1_hover: Option<system_epsilon::e1_sidebar::Hover>,
    speakers: Option<system_epsilon::map::Speakers>,
    e2_tables: std::cell::OnceCell<Result<system_epsilon::extras::Catalog, String>>,
    omega_lily: u8,
    lily_feedback: Option<(u8, u64, u8)>,
    shake: Option<shake::Shake>,
    page_angle: Option<u32>,
    vertical: Vec<TextSceneLayout>,
    vertical_start: usize,
    gaiji: Vec<(u8, i32, i32)>,
    gaiji_start: usize,
    pub(crate) visible_bytes: usize,
    vertical_x: i32,
    vertical_end: (i32, i32),
    pub(crate) saved_line_count: Option<u8>,
    pub(crate) drawing_region: [i32; 4],
    notice: Option<layers::Notice>,
    slots: [Option<TextureFrame>; 10],
    system: Option<Archive>,
    omega_archives: [Option<Archive>; 3],
    textures: TextureCache,
    text: Option<Text>,
    cpu: HeadlessRenderer,
    #[cfg(not(target_arch = "wasm32"))]
    gpu: Option<gpu::Recorder>,
}

impl Renderer {
    pub(crate) fn e2_catalog(&self) -> Result<&system_epsilon::extras::Catalog, String> {
        self.e2_tables
            .get_or_init(|| system_epsilon::extras::Catalog::load(&self.root))
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(crate) fn new(root: &Path, dialect: Dialect) -> Result<Self, String> {
        let size = extent(dialect);
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: size.width,
                height: size.height,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: PROFILE.into(),
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            root: root.to_owned(),
            dialect,
            window: 0,
            planes: layers::Planes::new(size),
            choice_seen: [false; 4],
            omega_portrait: None,
            omega_overlay: None,
            omega_motion: Default::default(),
            omega_alpha: 255,
            omega_vertical: false,
            e1_window_alpha: 255,
            e1_hover: None,
            speakers: None,
            e2_tables: Default::default(),
            omega_lily: 0,
            lily_feedback: None,
            shake: None,
            page_angle: None,
            vertical: Vec::new(),
            vertical_start: 0,
            gaiji: Vec::new(),
            gaiji_start: 0,
            visible_bytes: usize::MAX,
            vertical_x: 712,
            vertical_end: (712, 52),
            saved_line_count: None,
            drawing_region: [0, 0, 800, 600],
            notice: None,
            slots: Default::default(),
            system: None,
            omega_archives: [None, None, None],
            textures: TextureCache::new(NonZeroUsize::new(12).unwrap(), 24 * 1024 * 1024, 2048)
                .map_err(|error| error.to_string())?,
            text: None,
            cpu,
            #[cfg(not(target_arch = "wasm32"))]
            gpu: None,
        })
    }

    fn upload(
        &mut self,
        commands: &mut Vec<SceneCommand>,
        name: &str,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let frame = if let Some(frame) = self.textures.get(name) {
            frame
        } else {
            let frame = match self.dialect {
                Dialect::E1 | Dialect::E2 => {
                    let archive = match &mut self.system {
                        Some(archive) => archive,
                        None => self.system.insert(
                            Archive::open_images(&self.root, "system.dat")
                                .map_err(|_| "cannot open system.dat")?,
                        ),
                    };
                    archive
                        .entry(name.as_bytes())
                        .and_then(|input| surface(input, width, height, false))
                }
                Dialect::O1 => return Err("unexpected Epsilon system surface".into()),
            }
            .map_err(|_| format!("unavailable or unsupported system surface {name}"))?;
            self.textures
                .insert(name.into(), frame.clone())
                .map_err(|e| e.to_string())?;
            frame
        };
        commands.push(SceneCommand::UploadTexture {
            resource_id: name.into(),
            frame,
        });
        Ok(())
    }

    pub(crate) fn scene(
        &mut self,
        opacity: f32,
        op: Scene,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        if self.dialect == Dialect::O1 {
            return Err("scene does not belong to this Epsilon session".into());
        }
        match op {
            Scene::Window(mode) => {
                self.window = mode;
                self.reset_vertical();
                if mode == 1 {
                    let mut commands = self.planes.backdrop();
                    let start = commands.len();
                    self.page_window(&mut commands)?;
                    for cmd in &mut commands[start..] {
                        if let SceneCommand::Sprite { opacity: alpha, .. } = cmd {
                            *alpha *= opacity;
                        }
                    }
                    return self.capture(commands).map(Some);
                }
                Ok(None)
            }
            Scene::Fill { layer, color } => {
                self.layers(system_epsilon::layers::Command::Fill { layer, color })
            }
            Scene::Present { effect, duration } => {
                self.layers(system_epsilon::layers::Command::Present { effect, duration })
            }
            Scene::Card(index) if self.dialect == Dialect::E1 => {
                let mut commands = vec![SceneCommand::clear(BLACK)];
                let name = format!("maku_t_{index:02}.bmp");
                self.upload(&mut commands, &name, 230, 440)?;
                sprite(&mut commands, &name, RectI::new(0, 0, 230, 440), 520, 80);
                if let Some(SceneCommand::Sprite { opacity: alpha, .. }) = commands.last_mut() {
                    *alpha = opacity;
                }
                self.capture(commands).map(Some)
            }
            Scene::Card(_) => Err("unexpected card for this Epsilon revision".into()),
        }
    }

    pub(crate) fn e1_speaker_index(&self, name: &[u8]) -> std::io::Result<u8> {
        if name.is_empty() {
            return Ok(0);
        }
        let loaded;
        let table = match &self.speakers {
            Some(table) => table,
            None => {
                loaded = system_epsilon::map::Speakers::load(&self.root)?;
                &loaded
            }
        };
        Ok(table.atlas_index(name)?.unwrap_or(0))
    }

    fn reset_vertical(&mut self) {
        self.vertical.clear();
        self.gaiji.clear();
        self.gaiji_start = 0;
        self.saved_line_count = None;
        self.vertical_start = 0;
        self.vertical_end = if self.dialect == Dialect::E1 {
            (680, 12)
        } else {
            (712, 52)
        };
        self.vertical_x = self.vertical_end.0;
    }
    pub(crate) fn commit_vertical(&mut self) {
        self.vertical_start = self.vertical.len();
        self.gaiji_start = self.gaiji.len();
        self.vertical_x = self.vertical_end.0;
    }

    fn draw_gaiji(&mut self, commands: &mut Vec<SceneCommand>) -> Result<(), String> {
        if self.gaiji.is_empty() {
            return Ok(());
        }
        let sheet = self.bitmap("system", b"gaiji.bmp")?;
        if sheet.height < 24
            || self
                .gaiji
                .iter()
                .any(|&(index, _, _)| u32::from(index) >= sheet.width / 24)
        {
            return Err("E1 external glyph outside gaiji.bmp".into());
        }
        commands.push(SceneCommand::UploadTexture {
            resource_id: "gaiji.bmp".into(),
            frame: sheet,
        });
        for &(index, x, y) in &self.gaiji {
            sprite(
                commands,
                "gaiji.bmp",
                RectI::new(i32::from(index) * 24, 0, 24, 24),
                x,
                y,
            );
        }
        Ok(())
    }

    fn e1_sidebar(&mut self, commands: &mut Vec<SceneCommand>) -> Result<(), String> {
        let vertical = self.window == 1;
        let Some(hover) = &self.e1_hover else {
            return Ok(());
        };
        if vertical && hover.visible().next().is_none() {
            return Ok(());
        }
        let id = if vertical {
            "window2_p.bmp"
        } else {
            "window_p.bmp"
        };
        let frame = self.bitmap("system", id.as_bytes())?;
        if (!vertical && (frame.width < 536 || frame.height < 62))
            || (vertical && (frame.width < 46 || frame.height < 314))
        {
            return Err("undersized E1 sidebar sheet".into());
        }
        commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame,
        });
        if !vertical {
            // 4826B0 draws the disabled notebook in mode 10.
            sprite(
                commands,
                id,
                RectI::new(if self.window == 10 { 408 } else { 472 }, 0, 64, 62),
                728,
                400,
            );
            self.upload(commands, "win_menu.bmp", 80, 158)?;
            sprite(
                commands,
                "win_menu.bmp",
                RectI::new(0, 0, 80, 158),
                720,
                442,
            );
        }
        for (index, alpha) in self.e1_hover.as_ref().unwrap().visible() {
            let Some(part) = system_epsilon::e1_sidebar::part(self.window, index) else {
                continue;
            };
            let [w, h] = part.size;
            commands.push(SceneCommand::Sprite {
                id: format!("e1-button-{index}"),
                texture_id: id.into(),
                source: Some(RectI::new(part.source[0], part.source[1], w, h)),
                destination: RectI::new(part.at[0], part.at[1], w, h),
                opacity: f32::from(alpha) / 255.,
                blend: BlendMode::Alpha,
            });
        }
        Ok(())
    }

    // 439986 selects the full-page window; 442350 restores it without text.
    // E1 491440 / 470840 blends window2.bmp under window2_w.bmp.
    fn page_window(&mut self, commands: &mut Vec<SceneCommand>) -> Result<(), String> {
        if self.dialect == Dialect::E1 {
            if self.window == 1 {
                self.upload(commands, "window2.bmp", 800, 600)?;
                commands.push(SceneCommand::Sprite {
                    id: "window2.bmp".into(),
                    texture_id: "window2.bmp".into(),
                    source: Some(RectI::new(0, 0, 800, 600)),
                    destination: RectI::new(0, 0, 800, 600),
                    opacity: f32::from(self.e1_window_alpha) / 255.,
                    blend: BlendMode::Alpha,
                });
                self.upload(commands, "window2_w.bmp", 800, 600)?;
                sprite(commands, "window2_w.bmp", RectI::new(0, 0, 800, 600), 0, 0);
            }
            return Ok(());
        }
        self.upload(commands, "window3.bmp", 760, 553)?;
        sprite(commands, "window3.bmp", RectI::new(0, 0, 760, 553), 22, 19);
        Ok(())
    }

    pub(crate) fn omega_window(&mut self, alpha: u8, value: i32) {
        if let Some(frame) = system_omega::lily_frame(value) {
            self.omega_lily = frame;
        }
        self.omega_alpha = alpha;
    }

    pub(crate) fn omega_page(
        &mut self,
        stage: &system_omega::scene::Stage,
        history: &system_epsilon::history::History,
        encoding: &'static Encoding,
    ) -> Result<(), String> {
        self.omega_vertical = stage.vertical;
        self.vertical.clear();
        if !stage.vertical {
            return Ok(());
        }
        let chinese = encoding == GBK || encoding == GB18030;
        if self.text.as_ref().is_none_or(|t| t.chinese != chinese) {
            self.text = Some(Text::new(chinese)?);
        }
        let text = self.text.as_ref().unwrap();
        let rows = history.entries();
        let skip = rows.len().saturating_sub(stage.page_rows as usize);
        let mut x = 1200;
        for [line, _, _] in rows.skip(skip) {
            x = system_omega::scene::vertical_row(line, x, |bytes, x, y, size| {
                if x < 0 || blank_line(bytes, encoding) {
                    return Ok(());
                }
                let mut glyph = text.region(bytes, encoding, RectI::new(x, y, 42, 42))?;
                glyph.request.key = format!("omega-vertical-{}", self.vertical.len());
                glyph.request.constraint.font_size = f32::from(size);
                glyph.request.constraint.line_height = f32::from(size);
                glyph.request.runs[0].direction = TextDirection::VerticalRightToLeft;
                glyph.request.features.push(roukaku_text::OpenTypeFeature {
                    tag: "vert".into(),
                    value: 1,
                });
                self.vertical.push(glyph);
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(crate) fn omega_page_frame(
        &mut self,
        alpha: u8,
        fading: bool,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut commands = self.planes.backdrop();
        if alpha != 0 || !fading {
            for (id, x, y, w, h, a) in [
                ("system/window1.png", 0, 0, 1280, 720, alpha),
                (
                    "system/window_menu.png",
                    600,
                    701,
                    610,
                    20,
                    if fading { alpha } else { 255 },
                ),
            ] {
                let frame = self.omega_sheet(id)?;
                if frame.width < w || frame.height < h {
                    return Err(format!("undersized Omega window: {id}"));
                }
                commands.push(SceneCommand::UploadTexture {
                    resource_id: id.into(),
                    frame,
                });
                commands.push(SceneCommand::Sprite {
                    id: id.into(),
                    texture_id: id.into(),
                    source: Some(RectI::new(0, 0, w, h)),
                    destination: RectI::new(x, y, w, h),
                    opacity: f32::from(a) / 255.,
                    blend: BlendMode::Alpha,
                });
            }
        }
        let mut managed = 0..0;
        if !fading && !self.vertical.is_empty() {
            let frame = self
                .text
                .as_mut()
                .unwrap()
                .scene
                .frame_parts(&self.vertical, 1.)
                .map_err(|e| e.to_string())?;
            let start = commands.len();
            commands.extend(frame.lifecycle);
            managed = start..commands.len();
            for layer in frame.layouts {
                commands.extend(layer.commands);
            }
        }
        self.capture_with_text(commands, managed)
    }

    pub(crate) fn set_choice_history(&mut self, seen: [bool; 4]) {
        self.choice_seen = seen;
    }

    pub(crate) fn draw(
        &mut self,
        event: &Event<'_>,
        encoding: &'static Encoding,
        focused: Option<usize>,
        speaker: &[u8],
    ) -> Result<Arc<Vec<u8>>, String> {
        if self.omega_vertical && matches!(event, Event::Text(..)) {
            return self.omega_page_frame(self.omega_alpha, false);
        }
        let partial;
        let event = if let Event::Text(mode, line) = event
            && encoding != encoding_rs::UTF_8
            && self.visible_bytes < line.len()
        {
            partial = Event::Text(*mode, &line[..self.visible_bytes]);
            &partial
        } else {
            event
        };
        let chinese = encoding == GBK || encoding == GB18030;
        let mut commands = self.planes.backdrop();
        if self
            .text
            .as_ref()
            .is_none_or(|text| text.chinese != chinese)
        {
            if let Some(text) = &mut self.text {
                commands.extend(text.scene.clear());
            }
            self.text = Some(Text::new(chinese)?);
        }
        let size = extent(self.dialect);
        let (regions, height) = match event {
            Event::Text(_, bytes) if self.dialect == Dialect::O1 => {
                for (id, x, y, w, h, alpha) in [
                    ("system/window.png", 63, 541, 1149, 156, self.omega_alpha),
                    ("system/window_frame.png", 0, 420, 1280, 300, 255),
                    ("system/window_menu.png", 600, 701, 610, 20, 255),
                ] {
                    let frame = self.omega_sheet(id)?;
                    if frame.width < w || frame.height < h {
                        return Err(format!("undersized Omega window: {id}"));
                    }
                    commands.push(SceneCommand::UploadTexture {
                        resource_id: id.into(),
                        frame,
                    });
                    commands.push(SceneCommand::Sprite {
                        id: id.into(),
                        texture_id: id.into(),
                        source: Some(RectI::new(0, 0, w, h)),
                        destination: RectI::new(x, y, w, h),
                        opacity: f32::from(alpha) / 255.0,
                        blend: BlendMode::Alpha,
                    });
                }
                if let Some((mode, _, alpha)) = self.lily_feedback
                    && alpha != 0
                {
                    let id = "system/q_save_menu.png";
                    let frame = self.omega_sheet(id)?;
                    if frame.width < 240 || frame.height < 166 {
                        return Err("undersized Omega feedback sheet".into());
                    }
                    commands.push(SceneCommand::UploadTexture {
                        resource_id: id.into(),
                        frame,
                    });
                    commands.push(SceneCommand::Sprite {
                        id: id.into(),
                        texture_id: id.into(),
                        source: Some(RectI::new(if mode == 1 { 120 } else { 0 }, 50, 120, 116)),
                        destination: RectI::new(1134, 425, 120, 116),
                        opacity: f32::from(alpha) / 255.0,
                        blend: BlendMode::Alpha,
                    });
                }
                let id = "system/lily_gauge.png";
                let frame = self.omega_sheet(id)?;
                if frame.width < 84 || frame.height < 9 * 104 {
                    return Err("undersized Omega lily gauge".into());
                }
                commands.push(SceneCommand::UploadTexture {
                    resource_id: id.into(),
                    frame,
                });
                sprite(
                    &mut commands,
                    id,
                    RectI::new(0, 104 * i32::from(self.omega_lily), 84, 104),
                    1156,
                    434,
                );
                if let Some(frame) = &self.omega_portrait {
                    let id = "omega-portrait.bmp";
                    commands.push(SceneCommand::UploadTexture {
                        resource_id: id.into(),
                        frame: frame.clone(),
                    });
                    sprite(&mut commands, id, RectI::new(0, 0, 178, 152), 65, 543);
                }
                let mut rows = Vec::with_capacity(64);
                let text = self.text.as_ref().unwrap();
                if !blank_line(speaker, encoding) {
                    rows.push(text.region(speaker, encoding, RectI::new(250, 566, 90, 120))?);
                }
                if !blank_line(bytes, encoding) {
                    if encoding == encoding_rs::UTF_8 {
                        rows.push(text.region(bytes, encoding, RectI::new(340, 572, 870, 125))?);
                    } else {
                        system_omega::scene::horizontal_row(
                            bytes,
                            340,
                            572,
                            |chunk, x, y, size| {
                                if blank_line(chunk, encoding) {
                                    return Ok(());
                                }
                                let mut part = text.region(
                                    chunk,
                                    encoding,
                                    RectI::new(x, y, u32::from(size) + 12, u32::from(size) + 12),
                                )?;
                                part.request.key = format!("omega-h-{}", rows.len());
                                part.request.constraint.font_size = f32::from(size);
                                part.request.constraint.line_height = f32::from(size);
                                rows.push(part);
                                Ok(())
                            },
                        )?;
                    }
                }
                (rows, 140)
            }
            Event::Text(_, bytes)
                if self.dialect == Dialect::E1 && matches!(self.window, 0 | 5 | 10) =>
            {
                let translated = encoding == encoding_rs::UTF_8;
                let name_source = if !translated && !blank_line(speaker, encoding) {
                    if self.speakers.is_none() {
                        self.speakers = Some(
                            system_epsilon::map::Speakers::load(&self.root)
                                .map_err(|_| "missing E1 speaker table")?,
                        );
                    }
                    self.speakers
                        .as_ref()
                        .unwrap()
                        .source(speaker)
                        .map_err(|_| "conflicting E1 speaker tables")?
                } else {
                    None
                };
                for (id, w, h, x, y, fade) in [
                    ("window.bmp", 720, 120, 0, 480, true),
                    ("window_l.bmp", 720, 120, 0, 480, false),
                    ("window_w.bmp", 720, 120, 0, 480, false),
                    ("win_name.bmp", 164, 35, 3, 442, true),
                    ("win_name_w.bmp", 164, 35, 3, 442, false),
                ] {
                    if y == 442
                        && name_source.is_none()
                        && !(translated && !blank_line(speaker, encoding))
                    {
                        continue;
                    }
                    self.upload(&mut commands, id, w, h)?;
                    commands.push(SceneCommand::Sprite {
                        id: id.into(),
                        texture_id: id.into(),
                        source: None,
                        destination: RectI::new(x, y, w, h),
                        opacity: if fade {
                            f32::from(self.e1_window_alpha) / 255.
                        } else {
                            1.
                        },
                        blend: BlendMode::Alpha,
                    });
                }
                self.e1_sidebar(&mut commands)?;
                if let Some((x, y)) = name_source {
                    self.upload(&mut commands, "w_name.bmp", 640, 260)?;
                    sprite(
                        &mut commands,
                        "w_name.bmp",
                        RectI::new(x, y, 128, 26),
                        20,
                        448,
                    );
                }
                self.gaiji.clear();
                let text = self.text.as_ref().unwrap();
                let mut regions = Vec::with_capacity(4);
                if translated && !blank_line(speaker, encoding) {
                    let mut name = text.region(speaker, encoding, RectI::new(20, 448, 128, 26))?;
                    name.request.constraint.font_size = 22.;
                    name.request.constraint.line_height = 26.;
                    regions.push(name);
                }
                if !blank_line(bytes, encoding) {
                    if encoding == encoding_rs::UTF_8 {
                        let mut line =
                            text.region(bytes, encoding, RectI::new(52, 496, 576, 105))?;
                        line.request.constraint.font_size = 24.;
                        line.request.constraint.line_height = 35.;
                        regions.push(line);
                    } else {
                        let mut runs = Vec::new();
                        system_epsilon::backlog::e1_dialogue(bytes, &mut runs)?;
                        for run in runs {
                            if let Some(index) = system_epsilon::backlog::gaiji(run.bytes) {
                                self.gaiji.push((index, run.x, run.y));
                                continue;
                            }
                            if blank_line(run.bytes, encoding) {
                                continue;
                            }
                            let mut part = text.region(
                                run.bytes,
                                encoding,
                                RectI::new(run.x, run.y, 720, 35),
                            )?;
                            part.request.key = format!("e1-dialogue-{}", regions.len());
                            part.request.constraint.font_size = f32::from(run.size);
                            part.request.constraint.line_height = f32::from(run.size);
                            regions.push(part);
                        }
                    }
                }
                self.draw_gaiji(&mut commands)?;
                (regions, 105)
            }
            Event::Text(_, bytes) if self.dialect == Dialect::E2 && self.window == 0 => {
                self.upload(&mut commands, "window.bmp", 782, 170)?;
                sprite(
                    &mut commands,
                    "window.bmp",
                    RectI::new(0, 0, 782, 170),
                    9,
                    429,
                );
                let text = self.text.as_ref().unwrap();
                let mut regions = Vec::with_capacity(5);
                if !blank_line(speaker, encoding) {
                    let mut name = text.region(speaker, encoding, RectI::new(48, 441, 700, 39))?;
                    name.request.key = "ig-speaker".into();
                    regions.push(name);
                }
                if encoding == encoding_rs::UTF_8 {
                    if !blank_line(bytes, encoding) {
                        regions.push(text.region(
                            bytes,
                            encoding,
                            RectI::new(62, 480, 624, 120),
                        )?);
                    }
                } else {
                    let mut runs = Vec::with_capacity(4);
                    system_epsilon::backlog::dialogue(bytes, &mut runs)?;
                    for run in runs {
                        if blank_line(run.bytes, encoding) {
                            continue;
                        }
                        let mut part =
                            text.region(run.bytes, encoding, RectI::new(run.x, run.y, 800, 39))?;
                        part.request.key = format!("ig-page-{}", regions.len());
                        part.request.constraint.font_size = f32::from(run.size);
                        part.request.constraint.line_height = f32::from(run.size);
                        regions.push(part);
                    }
                }
                (regions, 120)
            }
            Event::Text(_, bytes)
                if ((self.dialect == Dialect::E2 && self.window != 0)
                    || (self.dialect == Dialect::E1 && self.window == 1))
                    && encoding != encoding_rs::UTF_8 =>
            {
                if self.window == 1 {
                    self.page_window(&mut commands)?;
                    if self.dialect == Dialect::E1 {
                        self.e1_sidebar(&mut commands)?;
                    }
                }
                self.vertical.truncate(self.vertical_start);
                self.gaiji.truncate(self.gaiji_start);
                let mut runs = Vec::new();
                self.vertical_end = if self.dialect == Dialect::E1 {
                    system_epsilon::backlog::e1_vertical(bytes, self.vertical_x, &mut runs)?
                } else {
                    system_epsilon::backlog::vertical(bytes, speaker, self.vertical_x, &mut runs)?
                };
                let text = self.text.as_ref().unwrap();
                for run in runs {
                    if self.dialect == Dialect::E1
                        && let Some(index) = system_epsilon::backlog::gaiji(run.bytes)
                    {
                        self.gaiji.push((index, run.x, run.y));
                        continue;
                    }
                    if blank_line(run.bytes, encoding) || run.x < 0 {
                        continue;
                    }
                    let mut glyph =
                        text.region(run.bytes, encoding, RectI::new(run.x, run.y, 52, 39))?;
                    glyph.request.key = format!("vertical-{}", self.vertical.len());
                    glyph.request.constraint.font_size = f32::from(run.size);
                    glyph.request.constraint.line_height = f32::from(run.size);
                    if self.window == 1 {
                        glyph.request.constraint.max_width = f32::from(run.size);
                        glyph.request.constraint.max_height = Some(52.);
                        glyph.request.runs[0].direction = TextDirection::VerticalRightToLeft;
                        glyph.request.features.push(roukaku_text::OpenTypeFeature {
                            tag: "vert".into(),
                            value: 1,
                        });
                    }
                    self.vertical.push(glyph);
                }
                self.draw_gaiji(&mut commands)?;
                let text = self.text.as_mut().unwrap();
                let mut managed = 0..0;
                if self.vertical.is_empty() {
                    let start = commands.len();
                    commands.extend(text.scene.clear());
                    managed = start..commands.len();
                } else {
                    let frame = text
                        .scene
                        .frame_parts(&self.vertical, 1.)
                        .map_err(|e| e.to_string())?;
                    let start = commands.len();
                    commands.extend(frame.lifecycle);
                    managed = start..commands.len();
                    for layout in frame.layouts {
                        commands.extend(layout.commands);
                    }
                }
                return self.capture_with_text(commands, managed);
            }
            Event::Text(_, bytes) => {
                let inset = match (self.dialect, self.window) {
                    (Dialect::E1, 1) => {
                        self.page_window(&mut commands)?;
                        60
                    }
                    (Dialect::E2, 1) => {
                        self.page_window(&mut commands)?;
                        MARGIN
                    }
                    (Dialect::E2, 2) => 48,
                    _ => MARGIN,
                };
                let bounds = RectI::new(
                    inset as i32,
                    inset as i32,
                    size.width - 2 * inset,
                    size.height - 2 * inset,
                );
                if blank_line(bytes, encoding) {
                    if blank_line(speaker, encoding) {
                        commands.extend(self.text.as_mut().unwrap().scene.clear());
                        return self.capture(commands);
                    }
                    (
                        vec![
                            self.text
                                .as_ref()
                                .unwrap()
                                .region(speaker, encoding, bounds)?,
                        ],
                        bounds.height,
                    )
                } else {
                    let mut region = self
                        .text
                        .as_ref()
                        .unwrap()
                        .region(bytes, encoding, bounds)?;
                    if self.dialect == Dialect::E1 && self.window == 1 {
                        region.request.constraint.font_size = 22.0;
                    }
                    if blank_line(speaker, encoding) {
                        (vec![region], bounds.height)
                    } else {
                        let mut name = self
                            .text
                            .as_ref()
                            .unwrap()
                            .region(speaker, encoding, bounds)?;
                        name.request.key = "ig-speaker".into();
                        name.request.constraint.font_size = region.request.constraint.font_size;
                        region.translation.1 += LINE as i32;
                        (vec![name, region], bounds.height - LINE)
                    }
                }
            }
            Event::Choice(_, options) => {
                let first =
                    choice_row(self.dialect, options.len(), 0).ok_or("unsupported choice count")?;
                if self.dialect != Dialect::O1 {
                    self.upload(&mut commands, "select_base.bmp", 800, 600)?;
                    sprite(
                        &mut commands,
                        "select_base.bmp",
                        RectI::new(0, 0, 800, 600),
                        0,
                        0,
                    );
                }
                if self.dialect == Dialect::E2 {
                    self.upload(&mut commands, "select_p.bmp", 1014, 154)?;
                } else if self.dialect == Dialect::E1 {
                    self.upload(&mut commands, "select_p.bmp", 507, 216)?;
                } else {
                    let id = "system/select_p.png";
                    let frame = self.omega_sheet(id)?;
                    if frame.width < 907 || frame.height < 214 {
                        return Err("invalid Omega choice sheet".into());
                    }
                    commands.push(SceneCommand::UploadTexture {
                        resource_id: id.into(),
                        frame,
                    });
                }
                let mut rows = Vec::with_capacity(options.len());
                for (index, bytes) in options.iter().enumerate() {
                    let mut row = choice_row(self.dialect, options.len(), index).unwrap();
                    if self.dialect == Dialect::E2 {
                        for y in [71, 0] {
                            let source_x = if focused == Some(index) { 507 } else { 0 };
                            sprite(
                                &mut commands,
                                "select_p.bmp",
                                RectI::new(source_x, y, 507, 71),
                                row.x,
                                row.y,
                            );
                        }
                        let x = 400 - 13 * (bytes.len() / 2) as i32;
                        if x < row.x {
                            return Err("choice exceeds the E2 panel".into());
                        }
                        row.width -= (x - row.x) as u32;
                        row.x = x;
                        row.y += 21;
                    } else if self.dialect == Dialect::O1 {
                        let id = "system/select_p.png";
                        let active = focused == Some(index);
                        sprite(
                            &mut commands,
                            id,
                            RectI::new(0, if active { 74 } else { 0 }, 907, 74),
                            row.x,
                            row.y,
                        );
                        if self.choice_seen[index] {
                            sprite(
                                &mut commands,
                                id,
                                RectI::new(if active { 92 } else { 20 }, 150, 72, 64),
                                row.x - 12,
                                row.y - 7,
                            );
                        }
                        let offset = system_omega::choice_text_x(bytes.len() as u8);
                        row.x += offset;
                        row.width = (row.width as i32 - offset) as u32;
                        row.y += 23;
                    } else {
                        for y in [if focused == Some(index) { 72 } else { 144 }, 0] {
                            sprite(
                                &mut commands,
                                "select_p.bmp",
                                RectI::new(0, y, 507, 72),
                                row.x,
                                row.y,
                            );
                        }
                        let x = 400 - 12 * (bytes.len() / 2) as i32;
                        if x < row.x {
                            return Err("choice exceeds the E1 panel".into());
                        }
                        row.width -= (x - row.x) as u32;
                        row.x = x;
                        row.y += 24;
                    }
                    let mut region = self.text.as_ref().unwrap().region(bytes, encoding, row)?;
                    if self.dialect == Dialect::O1 {
                        region.request.constraint.font_size = 24.0;
                        region.rgba = if self.choice_seen[index] {
                            [255, 0, 128, 255]
                        } else {
                            [0, 0, 0, 255]
                        };
                    } else {
                        if self.dialect == Dialect::E1 {
                            region.request.constraint.font_size = 24.0;
                        }
                        if self.choice_seen[index] {
                            region.rgba = [0xa9, 0xbb, 0xff, 255];
                        }
                    }
                    rows.push(region);
                }
                (
                    rows,
                    first.height
                        - if self.dialect == Dialect::E2 {
                            21
                        } else if self.dialect == Dialect::O1 {
                            23
                        } else {
                            24
                        },
                )
            }
            _ => return Err("expected a text or choice event".into()),
        };
        if regions.is_empty() {
            commands.extend(self.text.as_mut().unwrap().scene.clear());
            return self.capture(commands);
        }
        let frame = self
            .text
            .as_mut()
            .unwrap()
            .scene
            .frame_parts_with_layout(&regions, 1.0, |index, layout| {
                if layout.height > height as f32
                    || layout.width > regions[index].request.constraint.max_width
                {
                    return Err(MediaError::message(
                        "script text exceeds the preview region",
                    ));
                }
                Ok(layout)
            })
            .map_err(|error| error.to_string())?;
        let start = commands.len();
        commands.extend(frame.lifecycle);
        let managed = start..commands.len();
        for layer in frame.layouts {
            commands.extend(layer.commands);
        }
        self.capture_with_text(commands, managed)
    }

    fn image_id(folder: &str, name: &[u8], encoding: &'static Encoding) -> Result<String, String> {
        let file = encoding
            .decode_without_bom_handling_and_without_replacement(name)
            .ok_or("invalid Omega image encoding")?;
        if file.contains(['/', '\\', ':']) || matches!(file.as_ref(), "" | "." | "..") {
            return Err("invalid Omega image name".into());
        }
        Ok(format!("{folder}/{file}"))
    }

    pub(crate) fn preload_omega_image(
        &mut self,
        folder: &str,
        name: &[u8],
        encoding: &'static Encoding,
    ) -> Result<(), String> {
        let image = self.omega_sheet(&Self::image_id(folder, name, encoding)?)?;
        if folder == "bgimage" {
            self.omega_overlay = Some((image, (0, 0, 0)));
        }
        Ok(())
    }

    pub(crate) fn omega_present(
        &mut self,
        stage: &system_omega::scene::Stage,
        encoding: &'static Encoding,
        now: u64,
    ) -> Result<TextureFrame, String> {
        let color = stage.fill.unwrap_or(0).to_be_bytes();
        let mut commands = vec![SceneCommand::clear([color[1], color[2], color[3], 255])];
        let mut sizes = [[0; 2]; 10];
        let (dx, dy) = self.omega_motion.offset();
        let overlay = self.omega_overlay.clone();
        let mut layer = |commands: &mut Vec<SceneCommand>,
                         folder: &str,
                         name: &[u8],
                         actor: Option<(usize, &system_omega::scene::Layer)>|
         -> Result<(), String> {
            if name.is_empty() {
                return Ok(());
            }
            let id = Self::image_id(folder, name, encoding)?;
            let frame = self.omega_sheet(&id)?;
            let mut opacity = 1.0;
            let destination = if let Some((index, actor)) = actor {
                sizes[index] = [frame.width, frame.height];
                if let Some((x, y, w, h, alpha)) =
                    self.omega_motion
                        .sample(index, now, frame.width, frame.height)
                {
                    if alpha == 0 || w == 0 || h == 0 {
                        return Ok(());
                    }
                    opacity = f32::from(alpha) / 255.0;
                    RectI::new(x + dx, y + dy, w, h)
                } else {
                    let scale = if actor.scale == 0 {
                        100
                    } else {
                        u32::from(actor.scale)
                    };
                    let width = frame.width * scale / 100;
                    let height = frame.height * scale / 100;
                    RectI::new(
                        i32::from(actor.center_x) - (width / 2) as i32 + dx,
                        i32::from(actor.top) + dy,
                        width,
                        height,
                    )
                }
            } else {
                RectI::new(dx, dy, frame.width, frame.height)
            };
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.clone(),
                frame,
            });
            commands.push(SceneCommand::Sprite {
                id: format!("omega-{}", commands.len()),
                texture_id: id,
                source: None,
                destination,
                opacity,
                blend: BlendMode::Alpha,
            });
            Ok(())
        };
        if stage.fill.is_none() {
            layer(&mut commands, "bgimage", &stage.background, None)?;
        }
        if let Some((frame, (x, y, alpha))) = overlay
            && alpha != 0
        {
            commands.push(SceneCommand::UploadTexture {
                resource_id: "omega-overlay".into(),
                frame,
            });
            commands.push(SceneCommand::Sprite {
                id: "omega-overlay".into(),
                texture_id: "omega-overlay".into(),
                source: Some(RectI::new(x, y, 1280, 720)),
                destination: RectI::new(0, 0, 1280, 720),
                opacity: f32::from(alpha) / 255.,
                blend: BlendMode::Alpha,
            });
        }
        for (index, actor) in stage.actors.iter().enumerate() {
            layer(&mut commands, "fgimage", &actor.name, Some((index, actor)))?;
        }
        let mut icon_sheet = None;
        for (i, (icon, shaken)) in stage.icon_parts().enumerate() {
            let (dx, dy) = if shaken { (dx, dy) } else { (0, 0) };
            let [x, y, w, h] = icon.destination;
            let [sx, sy, sw, sh] = icon.source;
            if !icon.active || icon.alpha == 0 || w <= 0 || h <= 0 || sw <= 0 || sh <= 0 {
                continue;
            }
            let id = "system/t_icon_cg.png";
            if icon_sheet.is_none() {
                let frame = self.omega_sheet(id)?;
                icon_sheet = Some((frame.width, frame.height));
                commands.push(SceneCommand::UploadTexture {
                    resource_id: id.into(),
                    frame,
                });
            }
            let (width, height) = icon_sheet.unwrap();
            if sx < 0 || sy < 0 || sx as u32 + sw as u32 > width || sy as u32 + sh as u32 > height {
                return Err("invalid Omega icon source".into());
            }
            commands.push(SceneCommand::Sprite {
                id: format!("omega-icon-{i}"),
                texture_id: id.into(),
                source: Some(RectI::new(sx.into(), sy.into(), sw as u32, sh as u32)),
                destination: RectI::new(i32::from(x) + dx, i32::from(y) + dy, w as u32, h as u32),
                opacity: icon.alpha.min(255) as f32 / 255.,
                blend: BlendMode::Alpha,
            });
        }
        let portrait = if stage.portrait.is_empty() {
            None
        } else {
            let frame = self.omega_sheet(&Self::image_id("fgimage", &stage.portrait, encoding)?)?;
            if frame.width < 178 || frame.height < 152 {
                return Err("invalid Omega portrait size".into());
            }
            Some(frame)
        };
        #[cfg(not(target_arch = "wasm32"))]
        let draws = self.gpu.as_ref().map(|_| gpu::Plan::from_sprites(&commands));
        let pixels = Arc::unwrap_or_clone(self.capture(commands)?);
        let next = TextureFrame::from_vec(1280, 720, pixels).map_err(|e| e.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(draws) = draws {
            self.planes.front_plan = draws.map(|plan| plan.bind(&next));
        }
        self.omega_portrait = portrait;
        self.omega_motion.set_sizes(sizes);
        Ok(std::mem::replace(&mut self.planes.front, next))
    }

    pub(crate) fn omega_confirm_load(
        &mut self,
        base: &TextureFrame,
        selected: Option<bool>,
        alpha: u8,
    ) -> Result<Arc<Vec<u8>>, String> {
        let id = "system/q_save_menu.png";
        let sheet = self.omega_sheet(id)?;
        if sheet.width < 520 || sheet.height < 378 {
            return Err("invalid Omega quick-load sheet".into());
        }
        let mut c = vec![
            SceneCommand::UploadTexture {
                resource_id: "confirm-base.bmp".into(),
                frame: base.clone(),
            },
            SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame: sheet,
            },
        ];
        sprite(
            &mut c,
            "confirm-base.bmp",
            RectI::new(0, 0, 1280, 720),
            0,
            0,
        );
        let mut part = |source, destination| {
            c.push(SceneCommand::Sprite {
                id: format!("confirm-{}", c.len()),
                texture_id: id.into(),
                source: Some(source),
                destination,
                opacity: f32::from(alpha) / 255.,
                blend: BlendMode::Alpha,
            })
        };
        part(RectI::new(321, 101, 62, 62), RectI::new(0, 0, 1280, 720));
        part(RectI::new(0, 170, 520, 208), RectI::new(380, 260, 520, 208));
        if let Some(ok) = selected {
            part(
                RectI::new(240, if ok { 0 } else { 48 }, 85, 48),
                RectI::new(if ok { 520 } else { 675 }, 372, 85, 48),
            );
        }
        self.capture(c)
    }

    pub(crate) fn omega_opening(
        &mut self,
        frame: system_omega::opening::Frame,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut commands = vec![SceneCommand::clear([0, 0, 0, 255])];
        for (id, alpha) in [(frame.previous, 255), (Some(frame.image), frame.alpha)] {
            let Some(id) = id else { continue };
            let image = self.omega_sheet(id)?;
            if image.width != 1280 || image.height != 720 {
                return Err(format!("invalid Omega opening dimensions: {id}"));
            }
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame: image,
            });
            commands.push(SceneCommand::Sprite {
                id: id.into(),
                texture_id: id.into(),
                source: None,
                destination: RectI::new(0, 0, 1280, 720),
                opacity: f32::from(alpha) / 255.,
                blend: BlendMode::Alpha,
            });
        }
        self.capture(commands)
    }

    pub(crate) fn omega_credits(
        &mut self,
        frame: system_omega::credits::Frame,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut c = vec![SceneCommand::clear([0, 0, 0, 255])];
        let full = RectI::new(0, 0, 1280, 720);
        let mut draw =
            |id: &str, source: RectI, destination: RectI, alpha: u8| -> Result<(), String> {
                if alpha == 0 {
                    return Ok(());
                }
                let image = if id == "credit-white" {
                    TextureFrame::from_vec(1, 1, vec![255; 4]).map_err(|e| e.to_string())?
                } else {
                    self.omega_sheet(id)?
                };
                if source.x as u32 + source.width > image.width
                    || source.y as u32 + source.height > image.height
                {
                    return Err(format!("undersized Omega credit layer: {id}"));
                }
                c.push(SceneCommand::UploadTexture {
                    resource_id: id.into(),
                    frame: image,
                });
                c.push(SceneCommand::Sprite {
                    id: id.into(),
                    texture_id: id.into(),
                    source: Some(source),
                    destination,
                    opacity: f32::from(alpha) / 255.,
                    blend: BlendMode::Alpha,
                });
                Ok(())
            };
        if frame.base != 0 {
            draw(
                &format!("system/creditbase{:02}.bmp", frame.base),
                full,
                full,
                255,
            )?;
            if frame.card_alpha != 0 {
                draw(
                    &format!("system/credit{:02}.png", frame.card),
                    full,
                    full,
                    frame.card_alpha,
                )?;
            }
        } else {
            draw("system/uro_credit03.bmp", full, full, 255)?;
            for (i, y) in frame.strips.into_iter().enumerate() {
                if y == 0 {
                    continue;
                }
                let height = u32::from(y.min(720).min(2768 - y));
                draw(
                    &format!("system/uro_credit03_{:02}.png", i + 1),
                    RectI::new(0, i32::from(y.saturating_sub(720)), 280, height),
                    RectI::new(250, i32::from(720u16.saturating_sub(y)), 280, height),
                    255,
                )?;
            }
        }
        draw("credit-white", RectI::new(0, 0, 1, 1), full, frame.white)?;
        draw("system/uro_credit03_.bmp", full, full, frame.closing)?;
        self.capture(c)
    }

    pub(crate) fn omega_settings(
        &mut self,
        state: &system_omega::control::State,
        panel: system_omega::control::settings::Panel,
    ) -> Result<Arc<Vec<u8>>, String> {
        let base = if panel.voices {
            "system/voice_base.png"
        } else {
            "system/config_base.png"
        };
        let sheet = "system/config_p.png";
        let mut commands = vec![SceneCommand::clear([0, 0, 0, 255])];
        for id in [base, sheet] {
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame: self.omega_sheet(id)?,
            });
        }
        sprite(&mut commands, base, RectI::new(0, 0, 1280, 720), 0, 0);
        if panel.voices {
            let id = "system/erika.png";
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame: self.omega_sheet(id)?,
            });
            sprite(
                &mut commands,
                id,
                RectI::new(0, if state.alternate_voice() { 34 } else { 0 }, 140, 34),
                771,
                418,
            );
        }
        panel.parts(state, |x, y, sx, sy, w, h| {
            sprite(&mut commands, sheet, RectI::new(sx, sy, w, h), x, y)
        });
        self.capture(commands)
    }

    fn omega_sheet(&mut self, id: &str) -> Result<TextureFrame, String> {
        if let Some(image) = self.textures.get(id) {
            return Ok(image);
        }
        const MAX_OMEGA_IMAGE: u64 = 16 * 1024 * 1024;
        // Himorogi.dll 1000ADD0: mode 1 resolves mounted /data/<archive>/ before /boot/.
        let mut from_archive = None;
        if let Some((folder, leaf)) = id.split_once('/') {
            let slot = match folder {
                "system" => Some((0, "system.iga")),
                "bgimage" => Some((1, "bgimage.iga")),
                "fgimage" => Some((2, "fgimage.iga")),
                _ => None,
            };
            if let Some((index, archive_name)) = slot {
                if self.omega_archives[index].is_none()
                    && self.root.join(archive_name).try_exists().unwrap_or(false)
                {
                    self.omega_archives[index] = Some(
                        Archive::open(&self.root, archive_name)
                            .map_err(|e| format!("cannot open {archive_name}: {e}"))?,
                    );
                }
                if let Some(archive) = self.omega_archives[index].as_mut() {
                    match archive.entry(leaf.as_bytes()) {
                        Ok(mut entry) => {
                            let size = entry.limit();
                            if size > MAX_OMEGA_IMAGE {
                                return Err("oversized Omega sheet".into());
                            }
                            let mut bytes = vec![0; size as usize];
                            entry.read_exact(&mut bytes).map_err(|e| e.to_string())?;
                            from_archive = Some(bytes);
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.to_string()),
                    }
                }
            }
        }
        let bytes = match from_archive {
            Some(bytes) => bytes,
            None => {
                let path = shinki_emu_sdk::resolve_game_file(&self.root, id)
                    .map_err(|_| format!("missing Omega logical image: {id}"))?;
                let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
                let size = file.metadata().map_err(|e| e.to_string())?.len();
                if size > MAX_OMEGA_IMAGE {
                    return Err("oversized Omega sheet".into());
                }
                let mut bytes = vec![0; size as usize];
                file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
                bytes
            }
        };
        self.textures
            .decode(id.into(), &bytes)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn omega_indicator(
        &mut self,
        previous: Option<&[u8]>,
        index: u8,
    ) -> Result<Arc<Vec<u8>>, String> {
        let id = "system/click_wait.png";
        let sheet = self.omega_sheet(id)?;
        if sheet.width < 29 * 32 || sheet.height < 32 {
            return Err("invalid Omega indicator sheet".into());
        }
        let mut commands = if let Some(pixels) = previous {
            let mut c = vec![SceneCommand::UploadTexture {
                resource_id: "wait-base.bmp".into(),
                frame: TextureFrame::from_vec(1280, 720, pixels.to_vec())
                    .map_err(|e| e.to_string())?,
            }];
            sprite(&mut c, "wait-base.bmp", RectI::new(0, 0, 1280, 720), 0, 0);
            c
        } else {
            self.planes.backdrop()
        };
        commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame: sheet,
        });
        sprite(
            &mut commands,
            id,
            RectI::new(32 * i32::from(index), 0, 32, 32),
            1060,
            660,
        );
        self.capture(commands)
    }

    pub(crate) fn wait_cursor(
        &mut self,
        base: &TextureFrame,
        frame: system_epsilon::cursor::Frame,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut c = Vec::with_capacity(14);
        c.push(SceneCommand::UploadTexture {
            resource_id: "cursor-base.bmp".into(),
            frame: base.clone(),
        });
        sprite(&mut c, "cursor-base.bmp", RectI::new(0, 0, 800, 600), 0, 0);
        self.upload(&mut c, "c_wait.bmp", 560, 73)?;
        let (x, y) = if self.window == 0 {
            (720, 525)
        } else {
            (self.vertical_end.0 + 20, self.vertical_end.1 - 11)
        };
        for i in 0..frame.count {
            let large = frame.enlarged && i + 1 == frame.count;
            c.push(SceneCommand::Sprite {
                id: format!("e2-wait-{i}"),
                texture_id: "c_wait.bmp".into(),
                source: Some(RectI::new(
                    i32::from(i) * 70,
                    0,
                    70,
                    if large { 72 } else { 73 },
                )),
                destination: if large {
                    RectI::new(x - 2, y - 3, 74, 76)
                } else {
                    RectI::new(x, y, 70, 73)
                },
                opacity: f32::from(frame.alpha) / 255.,
                blend: BlendMode::Alpha,
            });
        }
        self.capture(c)
    }

    fn capture(&mut self, commands: Vec<SceneCommand>) -> Result<Arc<Vec<u8>>, String> {
        self.capture_with_text(commands, 0..0)
    }

    fn capture_with_text(
        &mut self,
        commands: Vec<SceneCommand>,
        text_managed: std::ops::Range<usize>,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut uploaded = std::collections::HashSet::new();
        let mut to_release = Vec::new();
        let mut out = Vec::with_capacity(commands.len() + 8);
        for (idx, cmd) in commands.into_iter().enumerate() {
            if !text_managed.contains(&idx)
                && let SceneCommand::UploadTexture { resource_id, .. } = &cmd
            {
                if !uploaded.insert(resource_id.clone()) {
                    continue;
                }
                to_release.push(resource_id.clone());
            }
            out.push(cmd);
        }
        for resource_id in to_release {
            out.push(SceneCommand::ReleaseResource { resource_id });
        }
        let frame = self
            .cpu
            .capture_frame(&out)
            .map_err(|error| error.to_string())?;
        let pixels = Arc::new(frame.bytes);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(gpu) = &mut self.gpu {
            gpu.capture(&pixels, &out, self.planes.front_plan.as_ref());
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_rows_are_half_open_and_exclude_the_margins() {
        for (n, y) in [(1, 210), (2, 170), (3, 140), (4, 118)] {
            for i in 0..n {
                let top = (y + 76 * i) as f32;
                assert_eq!(choice_at(Dialect::E1, n, 157., top), Some(i));
                assert_eq!(choice_at(Dialect::E1, n, 663.9, top + 71.9), Some(i));
                assert_eq!(choice_at(Dialect::E1, n, 664., top), None);
                assert_eq!(choice_at(Dialect::E1, n, 400., top + 72.), None);
            }
        }
        assert_eq!(choice_at(Dialect::E1, 5, 400., 210.), None);
        let hit = |x, y| choice_at(Dialect::E2, 2, x, y);
        assert_eq!(hit(158.0, 140.0), Some(0));
        assert_eq!(hit(664.9, 210.9), Some(0));
        assert_eq!(hit(665.0, 210.0), None);
        assert_eq!(hit(400.0, 211.0), None);
        assert_eq!(hit(400.0, 239.9), None);
        assert_eq!(hit(400.0, 240.0), Some(1));
        assert_eq!(hit(157.9, 300.0), None);
        assert_eq!(hit(400.0, f32::NAN), None);
        assert_eq!(choice_at(Dialect::O1, usize::MAX, 640.0, 360.0), None);
        let omega = |n, x, y| choice_at(Dialect::O1, n, x, y);
        assert_eq!(omega(1, 640.0, 360.0), None);
        assert_eq!(omega(1, 132.0, 186.0), Some(0));
        assert_eq!(omega(4, 1039.0, 186.0), None);
        assert_eq!(omega(4, 132.0, 260.0), None);
        assert_eq!(omega(4, 229.0, 264.0), Some(1));
        assert_eq!(omega(4, 1231.0, 415.0), Some(2));
        assert_eq!(omega(3, 36.0, 108.0), None);
        assert_eq!(omega(4, 36.0, 108.0), Some(3));
    }
}

// One-shot UI reads share the runtime bank's explicit override precedence.
// Only self-describing BMP data reaches the pixel decoder.
pub(crate) fn image_asset(
    root: &Path,
    path: &str,
    size: Option<(u32, u32)>,
) -> io::Result<TextureFrame> {
    let (folder, leaf) = path.split_once('/').ok_or(io::ErrorKind::InvalidInput)?;
    let mut bank = Archive::open_images(root, &format!("{folder}.dat"))?;
    let input = io::BufReader::new(bank.entry(leaf.as_bytes())?);
    match size {
        Some((w, h)) => surface(input, w, h, false),
        None => layers::bitmap(input),
    }
}

pub(crate) fn blank_line(bytes: &[u8], encoding: &'static Encoding) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let space = if encoding == GBK || encoding == GB18030 {
        [0xa1, 0xa1]
    } else {
        [0x81, 0x40]
    };
    bytes.iter().all(u8::is_ascii_whitespace)
        || (encoding != encoding_rs::UTF_8 && bytes.chunks(2).all(|p| p == space))
}

impl Renderer {
    pub(crate) fn start_lily(&mut self, mode: u8, now: u64) {
        self.lily_feedback = (mode != 0).then_some((mode, now, 0));
    }
    pub(crate) fn tick_lily(&mut self, now: u64) -> bool {
        let Some((mode, start, previous)) = self.lily_feedback else {
            return false;
        };
        let elapsed = now.saturating_sub(start) / 1_000_000;
        let alpha = system_omega::lily_alpha(elapsed);
        self.lily_feedback = (elapsed < 1100).then_some((mode, start, alpha));
        alpha != previous
    }
}

#[test]
fn omega_fill_does_not_request_an_inactive_background() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::O1).unwrap();
    let mut stage = system_omega::scene::Stage::default();
    stage.background.extend_from_slice(b"not-loaded.bmp");
    stage.fill = Some(0xff123456);
    renderer
        .omega_present(&stage, encoding_rs::SHIFT_JIS, 0)
        .unwrap();
    assert_eq!(&renderer.front_pixels()[..4], &[0x12, 0x34, 0x56, 255]);
}

#[test]
fn e1_external_glyph_uses_selected_cell_and_survives_column_commit() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E1).unwrap();
    let width = 36 * 24;
    let mut pixels = vec![0; 4 * width * 24];
    for row in pixels.chunks_exact_mut(4 * width) {
        row[35 * 24 * 4..].fill(255);
    }
    renderer
        .textures
        .insert(
            "system/gaiji.bmp".into(),
            TextureFrame::from_vec(width as u32, 24, pixels).unwrap(),
        )
        .unwrap();
    renderer.gaiji.push((35, 78, 496));
    renderer.commit_vertical();
    renderer.gaiji.push((27, 200, 100));
    renderer.gaiji.truncate(renderer.gaiji_start);
    let mut commands = renderer.planes.backdrop();
    renderer.draw_gaiji(&mut commands).unwrap();
    let image = renderer.capture(commands).unwrap();
    let at = (496 * 800 + 78) * 4;
    assert_eq!(&image[at..at + 4], &[255; 4]);
    assert_eq!(image[at - 4], 0);
    assert_eq!(image[at + 24 * 4], 0);
    renderer.gaiji.push((36, 0, 0));
    assert!(renderer.draw_gaiji(&mut Vec::new()).is_err());
    renderer.reset_vertical();
    assert!(renderer.gaiji.is_empty());
}

#[test]
fn e1_sidebar_draws_notebook_and_hover_in_the_native_regions() {
    let mut renderer = Renderer::new(Path::new("."), Dialect::E1).unwrap();
    let mut atlas = vec![0; 610 * 64 * 4];
    for row in atlas.as_chunks_mut::<{ 610 * 4 }>().0 {
        for (x, red) in [(136, 55), (408, 123), (472, 202)] {
            row[x * 4..x * 4 + 4].copy_from_slice(&[red, 0, 0, 255]);
        }
    }
    renderer
        .textures
        .insert(
            "system/window_p.bmp".into(),
            TextureFrame::from_vec(610, 64, atlas).unwrap(),
        )
        .unwrap();
    renderer
        .textures
        .insert(
            "win_menu.bmp".into(),
            TextureFrame::from_vec(80, 158, vec![255; 80 * 158 * 4]).unwrap(),
        )
        .unwrap();
    renderer
        .e1_hover
        .get_or_insert_default()
        .tick(Some(2), 200_000_000);
    for (mode, red) in [(0, 202), (10, 123)] {
        renderer.window = mode;
        let mut commands = vec![SceneCommand::clear([0, 0, 0, 255])];
        renderer.e1_sidebar(&mut commands).unwrap();
        let frame = renderer.capture(commands).unwrap();
        assert_eq!(frame[(400 * 800 + 728) * 4], red);
        assert_eq!(frame[(504 * 800 + 730) * 4], 55);
        assert_eq!(frame[(599 * 800 + 799) * 4], 255);
    }
}

#[test]
fn omega_png_and_custom_textures_release_between_captures() {
    let mut renderer = Renderer::new(Path::new("."), Dialect::O1).unwrap();
    let tex = TextureFrame::from_vec(2, 2, vec![255; 16]).unwrap();
    for _ in 0..3 {
        let commands = vec![
            SceneCommand::clear([0, 0, 0, 255]),
            SceneCommand::UploadTexture {
                resource_id: "system/title_base.png".into(),
                frame: tex.clone(),
            },
            SceneCommand::UploadTexture {
                resource_id: "system/title_base.png".into(),
                frame: tex.clone(),
            },
            SceneCommand::UploadTexture {
                resource_id: "title-black".into(),
                frame: tex.clone(),
            },
            SceneCommand::Sprite {
                id: "s1".into(),
                texture_id: "system/title_base.png".into(),
                source: None,
                destination: RectI::new(0, 0, 2, 2),
                opacity: 1.0,
                blend: BlendMode::Alpha,
            },
        ];
        let frame = renderer.capture(commands).unwrap();
        assert_eq!(&frame[..4], &[255; 4]);
    }
}
