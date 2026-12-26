use super::*;
use system_epsilon::actor_motion::{Command as MotionCommand, Pose, Step, Tracks};

#[derive(Default)]
pub(super) struct ActorMotion {
    tracks: Tracks,
    visible: [Option<Pose>; 5],
}

fn origin(pose: Pose, body: &TextureFrame) -> [i32; 2] {
    let offset = if pose.left_aligned {
        0
    } else {
        body.width as i32 / 2
    };
    [i32::from(pose.x) - offset, i32::from(pose.y)]
}

// The transient sprite belongs below the message window. Only phase 2 writes
// into the clean front plane; moving actors must not leave a trail there.
impl Planes {
    pub(super) fn motion_sprites(&self, commands: &mut Vec<SceneCommand>) {
        for (slot, pose) in self.motion.visible.iter().enumerate() {
            let Some(pose) = *pose else { continue };
            if pose.alpha == 0 {
                continue;
            }
            let body = &self.actors[slot].as_ref().unwrap().body;
            let [x, y] = origin(pose, body);
            let name = format!("layer/motion-{slot}.bmp");
            commands.push(SceneCommand::UploadTexture {
                resource_id: name.clone(),
                frame: body.clone(),
            });
            sprite(commands, &name, rect(body), x, y);
            if let Some(SceneCommand::Sprite { opacity, .. }) = commands.last_mut() {
                *opacity = f32::from(pose.alpha) / 255.0;
            }
        }
    }

    fn start_motion(&mut self, command: MotionCommand) -> Result<(), String> {
        if let MotionCommand::Start { slot, .. } = command {
            self.actors
                .get(usize::from(slot))
                .and_then(Option::as_ref)
                .ok_or_else(|| format!("missing E1 motion actor {slot}"))?;
        }
        self.motion.tracks.apply(command).map_err(String::from)
    }

    fn advance_motion(&mut self, delta_ns: u64) -> bool {
        let mut dirty = false;
        for (slot, step) in self.motion.tracks.tick(delta_ns).into_iter().enumerate() {
            let visible = match step {
                Some(Step::Begin(center)) => {
                    self.placement[slot] = Some([center, 0]);
                    None
                }
                Some(Step::Draw(pose)) => Some(pose),
                Some(Step::Commit(pose)) => {
                    if pose.alpha == 0 {
                        self.placement[slot] = None;
                    } else {
                        self.placement[slot] = Some([pose.x, 0]);
                        let body = &self.actors[slot].as_ref().unwrap().body;
                        #[cfg(not(target_arch = "wasm32"))]
                        let plan = self.front_plan.take().and_then(|s| s.take_for(&self.front));
                        commit(&mut self.front, body, pose);
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(mut plan) = plan {
                            let [x, y] = origin(pose, body);
                            plan.sprite(
                                body,
                                None,
                                RectI::new(x, y, body.width, body.height),
                                f32::from(pose.alpha) / 255.,
                                BlendMode::Alpha,
                            );
                            self.front_plan = Some(plan.bind(&self.front));
                        }
                    }
                    dirty = true;
                    None
                }
                None => None,
            };
            dirty |= self.motion.visible[slot] != visible;
            self.motion.visible[slot] = visible;
        }
        dirty
    }
}

fn commit(front: &mut TextureFrame, body: &TextureFrame, pose: Pose) {
    let at = origin(pose, body);
    let pixels = front.rgba8.make_mut_for_update();
    if pose.alpha == 255 {
        blit(pixels, front.width, at, body, rect(body), true);
        return;
    }
    // Scale source coverage in the clipped rectangle only. Keep the actor's
    // original bitmap intact for later placements of the same slot.
    let [x, y] = at;
    let left = x.max(0);
    let right = (x + body.width as i32).min(front.width as i32);
    if left >= right {
        return;
    }
    let count = (right - left) as usize * 4;
    for row in y.max(0)..(y + body.height as i32).min(front.height as i32) {
        let d = (row as usize * front.width as usize + left as usize) * 4;
        let s = ((row - y) as usize * body.width as usize + (left - x) as usize) * 4;
        let src = &body.rgba8.as_slice()[s..s + count];
        for (out, pixel) in pixels[d..d + count]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            let alpha = u32::from(pose.alpha) * u32::from(pixel[3]);
            for c in 0..3 {
                out[c] = ((u32::from(out[c]) * (65025 - alpha) + u32::from(pixel[c]) * alpha)
                    / 65025) as u8;
            }
            out[3] = 255;
        }
    }
}

impl Renderer {
    pub(crate) fn actor_motion(&mut self, command: MotionCommand) -> Result<(), String> {
        if self.dialect != Dialect::E1 {
            return Err("actor motion outside E1".into());
        }
        self.planes.start_motion(command)
    }

    /// Tick once before drawing text/choices and before applying notice/shake.
    /// A changed backdrop needs a redraw even if the VM is waiting for input.
    pub(crate) fn tick_actor_motion(&mut self, delta_ns: u64) -> bool {
        if self.dialect != Dialect::E1 {
            return false;
        }
        let planes = &mut self.planes;
        planes.actor_ns = planes.actor_ns.saturating_add(delta_ns);
        let changed = planes.advance_motion(delta_ns);
        let actor = planes.motion.visible[0].map_or_else(
            || (planes.placement[0].map_or(400, |pos| pos[0]), 3),
            |pose| (pose.x, if pose.left_aligned { 3 } else { 1 }),
        );
        planes.icons.tick(planes.actor_ns / 1_000_000, actor) || changed
    }

    pub(crate) fn actor_motion_frame(&mut self) -> Result<Arc<Vec<u8>>, String> {
        self.capture(self.planes.backdrop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use system_epsilon::{Revision, actor_motion::decode};

    #[test]
    fn transient_sprite_leaves_front_clean_until_clipped_commit() {
        let mut planes = Planes::new(Extent {
            width: 3,
            height: 1,
        });
        let record = [
            0x6e, 20, 4, 0, 2, 0, 0, 0, 0, 0, 0, 0, 255, 0, 128, 0, 10, 0, 0, 0,
        ];
        let command = decode(&record, Revision::E1).unwrap();
        assert!(planes.start_motion(command).is_err());
        planes.actors[4] = Some(Actor {
            body: solid(2, 1, [255, 0, 0, 128]),
            face: None,
            name: Vec::new(),
        });
        planes.start_motion(command).unwrap();
        planes.advance_motion(0);
        assert!(planes.advance_motion(5_000_000));
        assert_eq!(planes.front.rgba8.as_slice(), BLACK.repeat(3));
        assert!(planes.advance_motion(5_000_000));
        assert!(planes.advance_motion(0));
        assert_eq!(
            planes.front.rgba8.as_slice(),
            &[64, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
        );
        assert!(!planes.advance_motion(10_000_000));
    }
}
