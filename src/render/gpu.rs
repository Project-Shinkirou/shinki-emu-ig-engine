//! Preserve the original logical surfaces for saves, masks and pixel effects.
//! Keep a second, immutable recipe only for scenes with known layer provenance.
use super::{BLACK, Renderer};
use roukaku_media_core::{BlendMode, RectI, SceneCommand as Cmd, TextureFrame};
use roukaku_platform::SceneFrame;
use shinki_emu_abi as abi;
use shinki_emu_sdk::{
    SceneTextureResidency, StageCanvas,
    gpu_scene::{GpuSceneHost, SceneOutput, SceneRequirements},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Weak},
};

type Slot = Rc<RefCell<Option<(Weak<Vec<u8>>, Plan)>>>;

pub(crate) struct Hosted {
    canvas: StageCanvas,
    slot: Slot,
    output: RefCell<SceneOutput>,
    residency: RefCell<SceneTextureResidency>,
}

// Keep the logical frame alive for the upload. Arc::make_mut on the
// producer side still detaches pending frames before editing pixels.
fn transient_frame(width: u32, height: u32, pixels: &Arc<Vec<u8>>) -> Result<TextureFrame, String> {
    let owner =
        roukaku_byte_source::OwnedByteBuffer::from_owner(Arc::clone(pixels), |v| v.as_slice());
    TextureFrame::from_buffer(
        width,
        height,
        roukaku_media_core::OwnedPixelBuffer::from_owned(owner),
    )
    .map_err(|e| e.to_string())
}

impl Hosted {
    pub(crate) fn title(&self) -> Title {
        Title {
            slot: self.slot.clone(),
            uploads: Vec::new(),
        }
    }

    pub(crate) fn open(
        host: Option<GpuSceneHost>,
        canvas: StageCanvas,
    ) -> Result<Option<Self>, String> {
        let Some(output) =
            SceneOutput::try_hosted(host, SceneRequirements::Sprites).map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let raster = canvas.raster();
        output
            .validate_raster(abi::Extent {
                width: raster.width,
                height: raster.height,
            })
            .map_err(|e| e.to_string())?;
        Ok(Some(Self {
            canvas,
            output: RefCell::new(output),
            slot: Default::default(),
            residency: Default::default(),
        }))
    }

    pub(crate) fn publish(&self, sequence: u64, pixels: &Arc<Vec<u8>>) -> Result<(), String> {
        let logical = self.canvas.logical();
        let raster = self.canvas.raster();
        let mut plan = self
            .slot
            .borrow()
            .as_ref()
            .filter(|(owner, _)| std::ptr::eq(owner.as_ptr(), Arc::as_ptr(pixels)))
            .map(|(_, plan)| plan.clone())
            .unwrap_or_default();
        let mut output = self.output.borrow_mut();
        let mut cache = self.residency.borrow_mut();
        if plan.draws.is_empty() {
            // Movie frames, CPU-only transitions, and native menu effects are
            // transient. Never register the flattened image as a game asset.
            let frame = transient_frame(logical.width, logical.height, pixels)?;
            plan.sprite(
                &frame,
                None,
                RectI::new(0, 0, logical.width, logical.height),
                1.,
                BlendMode::Opaque,
            );
            cache.prepare(&mut plan.draws).map_err(|e| e.to_string())?;
        } else {
            output
                .prepare_sprites(&mut cache, self.canvas, &mut plan.draws, &plan.sources)
                .map_err(|e| e.to_string())?;
        }
        let mut commands = Vec::with_capacity(plan.draws.len() + 4);
        commands.push(Cmd::PushClip {
            rect: self.canvas.viewport_rect().map_err(|e| e.to_string())?,
        });
        commands.push(Cmd::PushTransform {
            transform: self.canvas.logical_to_raster_transform(),
        });
        commands.extend(plan.draws);
        commands.extend([Cmd::PopTransform, Cmd::PopClip]);
        output
            .submit(
                &SceneFrame {
                    sequence,
                    width: raster.width,
                    height: raster.height,
                    clear_rgba: BLACK,
                    commands,
                    semantics: None,
                },
                abi::Extent {
                    width: logical.width,
                    height: logical.height,
                },
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

// Title renderers upload their immutable sheets only once, then submit
// sprite-only lists. Retain those source sheets, not prior rendered frames.
pub(crate) struct Title {
    slot: Slot,
    uploads: Vec<Cmd>,
}

impl Title {
    pub(crate) fn capture(&mut self, pixels: &Arc<Vec<u8>>, commands: &[Cmd]) {
        if commands
            .iter()
            .any(|c| matches!(c, Cmd::UploadTexture { .. }))
        {
            self.uploads.clear();
            self.uploads.extend(
                commands
                    .iter()
                    .filter(|c| matches!(c, Cmd::UploadTexture { .. }))
                    .cloned(),
            );
        }
        let mut batch = self.uploads.clone();
        batch.extend(
            commands
                .iter()
                .filter(|c| !matches!(c, Cmd::UploadTexture { .. }))
                .cloned(),
        );
        if let Some(plan) = Plan::from_sprites(&batch) {
            *self.slot.borrow_mut() = Some((Arc::downgrade(pixels), plan));
        }
    }
}

impl Renderer {
    pub(crate) fn with_output(mut self, gpu: &Hosted) -> Self {
        self.gpu = Some(Recorder {
            slot: gpu.slot.clone(),
            ..Default::default()
        });
        self.planes.record = true;
        self
    }
}

// Holding the original allocation forces copy-on-write on the next CPU edit.
// Any unmodelled blit, load or pixel effect invalidates the recipe automatically.
#[derive(Clone)]
pub(super) struct Snapshot {
    image: TextureFrame,
    plan: Plan,
}
impl Snapshot {
    pub(super) fn matches(&self, image: &TextureFrame) -> bool {
        self.image.width == image.width
            && self.image.height == image.height
            && std::ptr::eq(self.image.rgba8.as_slice(), image.rgba8.as_slice())
    }
    pub(super) fn plan(&self, image: &TextureFrame) -> Option<&Plan> {
        self.matches(image).then_some(&self.plan)
    }
    pub(super) fn take_for(self, image: &TextureFrame) -> Option<Plan> {
        self.matches(image).then_some(self.plan)
    }
}

#[derive(Clone, Default)]
pub(super) struct Plan {
    draws: Vec<Cmd>,
    sources: Vec<Option<RectI>>,
}

impl Plan {
    pub(super) fn bind(self, image: &TextureFrame) -> Snapshot {
        Snapshot {
            plan: self,
            image: image.clone(),
        }
    }
    #[cfg(test)]
    pub(super) fn sprite_count(&self) -> usize {
        self.draws.len()
    }
    pub(super) fn background(image: &TextureFrame) -> Self {
        let mut plan = Self::default();
        plan.sprite(
            image,
            None,
            RectI::new(0, 0, image.width, image.height),
            1.,
            BlendMode::Opaque,
        );
        plan
    }
    pub(super) fn sprite(
        &mut self,
        frame: &TextureFrame,
        source: Option<RectI>,
        destination: RectI,
        opacity: f32,
        blend: BlendMode,
    ) {
        self.draws.push(Cmd::Texture {
            id: format!("ig-{}", self.draws.len()),
            frame: frame.clone(),
            destination,
            opacity,
            blend,
        });
        self.sources.push(source);
    }
    fn push(&mut self, command: Cmd) {
        self.draws.push(command);
        self.sources.push(None);
    }
    pub(super) fn from_sprites(commands: &[Cmd]) -> Option<Self> {
        Self::record(commands, None, &HashMap::new(), None)
    }
    fn record(
        commands: &[Cmd],
        front: Option<&Snapshot>,
        glyphs: &HashMap<String, Cmd>,
        page: Option<&(Arc<Vec<u8>>, Plan)>,
    ) -> Option<Self> {
        let mut plan = Self::default();
        let mut textures = HashMap::new();
        let mut glyph_ids = std::collections::BTreeSet::new();
        for cmd in commands {
            match cmd {
                Cmd::Clear { rgba } => {
                    if *rgba != BLACK {
                        // A clear covers only the logical viewport, including on wide displays.
                        plan.push(Cmd::Rect {
                            id: "ig-clear".into(),
                            x: 0,
                            y: 0,
                            width: 1280,
                            height: 720,
                            rgba: *rgba,
                        });
                    }
                }
                Cmd::UploadTexture { resource_id, frame } => {
                    textures.insert(resource_id, frame);
                }
                Cmd::ReleaseResource { .. } | Cmd::UploadGlyph { .. } => {}
                Cmd::Sprite {
                    texture_id,
                    source,
                    destination,
                    opacity,
                    blend,
                    ..
                } => {
                    let frame = textures.get(texture_id)?;
                    let replay = match texture_id.as_str() {
                        "confirm-base.bmp" => return None,
                        "layer/front.bmp" => Some(front?.plan(frame)?),
                        "wait-base.bmp" | "cursor-base.bmp" => {
                            let (pixels, base) = page?;
                            if pixels.as_slice() != frame.rgba8.as_slice() {
                                return None;
                            }
                            Some(base)
                        }
                        _ => None,
                    };
                    if let Some(base) = replay {
                        plan.draws.extend_from_slice(&base.draws);
                        plan.sources.extend_from_slice(&base.sources);
                    } else {
                        plan.sprite(frame, *source, *destination, *opacity, *blend);
                    }
                }
                Cmd::GlyphRun { glyphs: run, .. } => {
                    for instance in run.iter() {
                        if glyph_ids.insert(&instance.resource_id) {
                            plan.push(glyphs.get(&instance.resource_id)?.clone());
                        }
                    }
                    plan.push(cmd.clone());
                }
                Cmd::Rect { .. }
                | Cmd::PushClip { .. }
                | Cmd::PopClip
                | Cmd::PushTransform { .. }
                | Cmd::PopTransform => plan.push(cmd.clone()),
                _ => return None,
            }
        }
        for resource_id in glyph_ids {
            plan.push(Cmd::ReleaseResource {
                resource_id: resource_id.clone(),
            });
        }
        Some(plan)
    }
}

#[derive(Default)]
pub(super) struct Recorder {
    slot: Slot,
    glyphs: HashMap<String, Cmd>,
    page: Option<(Arc<Vec<u8>>, Plan)>,
}
impl Recorder {
    pub(super) fn current(
        &self,
        pixels: &Arc<Vec<u8>>,
        front: Option<&Snapshot>,
        image: &TextureFrame,
    ) {
        if let Some(plan) = front.and_then(|binding| binding.plan(image)) {
            *self.slot.borrow_mut() = Some((Arc::downgrade(pixels), plan.clone()));
        }
    }
    pub(super) fn capture(
        &mut self,
        pixels: &Arc<Vec<u8>>,
        commands: &[Cmd],
        front: Option<&Snapshot>,
    ) {
        for cmd in commands {
            match cmd {
                Cmd::UploadGlyph { resource_id, .. } => {
                    self.glyphs.insert(resource_id.clone(), cmd.clone());
                }
                Cmd::ReleaseResource { resource_id } => {
                    self.glyphs.remove(resource_id);
                }
                _ => {}
            }
        }
        if let Some(plan) = Plan::record(commands, front, &self.glyphs, self.page.as_ref()) {
            if commands.iter().any(|cmd| {
                matches!(cmd, Cmd::UploadTexture {resource_id,..} if resource_id=="layer/front.bmp")
            }) {
                self.page=Some((pixels.clone(),plan.clone()));
            }
            *self.slot.borrow_mut() = Some((Arc::downgrade(pixels), plan));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use roukaku_media_core::Extent2D;
    use shinki_emu_sdk::gpu_scene::register_scaled_assets;

    #[test]
    fn transient_frame_retains_pixels_and_checks_dimensions() {
        let mut pixels = Arc::new(vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(transient_frame(2, 2, &pixels).is_err());
        let frame = transient_frame(2, 1, &pixels).unwrap();
        assert_eq!(frame.rgba8.allocation_ptr(), pixels.as_ptr());
        Arc::make_mut(&mut pixels)[0] = 99;
        drop(pixels);
        assert_eq!(frame.rgba8.as_slice(), &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn logical_input_and_full_raster_share_the_same_transform() {
        for (w, h, left) in [(800, 600, 480), (1280, 720, 0)] {
            let canvas = StageCanvas::new(Extent2D::new(w, h), Extent2D::new(3840, 2160)).unwrap();
            assert_eq!(
                canvas.viewport_rect().unwrap(),
                RectI::new(left, 0, 3840 - 2 * left as u32, 2160)
            );
            assert_eq!(canvas.contains_raster_point([10., 100.]), left == 0);
            let center = canvas.raster_to_logical_point([1920., 1080.]).unwrap();
            assert!(
                (center[0] - w as f32 / 2.).abs() < 0.001
                    && (center[1] - h as f32 / 2.).abs() < 0.001
            );
            assert!(Hosted::open(None, canvas).unwrap().is_none());
        }
    }

    #[test]
    fn omega_registers_separate_background_and_character_and_reuses_immutable_uploads() {
        let canvas = StageCanvas::new(Extent2D::new(1280, 720), Extent2D::new(3840, 2160)).unwrap();
        let mut src = Vec::new();
        for (name, side, a) in [("background", 4, 255), ("actor", 2, 128)] {
            src.push(Cmd::UploadTexture {
                resource_id: name.into(),
                frame: TextureFrame::from_vec(
                    side,
                    side,
                    [100, 120, 60, a].repeat((side * side) as usize),
                )
                .unwrap(),
            });
            src.push(Cmd::Sprite {
                id: name.into(),
                texture_id: name.into(),
                source: None,
                destination: RectI::new(0, 0, side, side),
                opacity: 1.,
                blend: BlendMode::Alpha,
            });
        }
        let mut cache = SceneTextureResidency::default();
        for first in [true, false] {
            let mut plan = Plan::from_sprites(&src).unwrap();
            // prepare_sprites accepts full images, use explicit full crops to exercise
            // register_scaled_assets with a test callback instead of a GPU driver.
            for (command, source) in plan.draws.iter().zip(&mut plan.sources) {
                if let Cmd::Texture { frame, .. } = command {
                    *source = Some(RectI::new(0, 0, frame.width, frame.height));
                }
            }
            cache
                .prepare_with_sources(&mut plan.draws, &plan.sources)
                .unwrap();
            let mut uploads = vec![];
            register_scaled_assets::<()>(
                canvas,
                &mut plan.draws,
                |_| true,
                |_, src, _, dst, flags| {
                    uploads.push((src.width, dst.width, flags));
                    Ok(true)
                },
            )
            .unwrap();
            if first {
                assert_eq!(
                    uploads,
                    [
                        (4, 12, abi::GPU_ASSET_FILTER_OPAQUE),
                        (2, 6, abi::GPU_ASSET_FILTER_ALPHA_SAFE)
                    ]
                );
            } else {
                assert!(uploads.is_empty());
            }
        }
    }

    #[test]
    fn cpu_mutations_invalidate_prior_scene_without_reusing_an_address() {
        let mut image = TextureFrame::from_vec(1, 1, BLACK.to_vec()).unwrap();
        let binding = Plan::background(&image).bind(&image);
        assert!(binding.matches(&image));
        image.rgba8.make_mut_for_update()[0] = 18;
        assert!(!binding.matches(&image));
        let input = [
            Cmd::UploadTexture {
                resource_id: "layer/front.bmp".into(),
                frame: image,
            },
            Cmd::Sprite {
                id: "base".into(),
                texture_id: "layer/front.bmp".into(),
                source: None,
                destination: RectI::new(0, 0, 1, 1),
                opacity: 1.,
                blend: BlendMode::Alpha,
            },
        ];
        assert!(Plan::record(&input, Some(&binding), &HashMap::new(), None).is_none());
    }
}
