//! Stage B replay playback: swaps the client-side render world for one
//! rebuilt from a `.hrec` recording and drives it record by record while
//! the integrated server idles on `hold_server`. The recording's own POV
//! camera replaces the view. `/replay` chat commands control it; the byte
//! layout itself lives only in `crate::replay` (reader) and
//! `crate::recorder` (writer), so a format tweak never touches this file.
//!
//! v1 limitations, by design: no dynamic relight on block changes (chunks
//! are lit once as they land), replay is single player only like the
//! recorder, and entity limb swing is approximated from travel distance.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

use horizon_client::{
    chunk::{BIOME_STRATEGY, Chunk, ColumnLayout, Section, block_strategy},
    entities::{ExperienceOrb, ItemEntity},
    export::VideoEncoder,
    items::ItemStack,
    light::{self, LightTables},
    mobs::Mob,
    recorder::{CLASS_ITEM, CLASS_MOB, CLASS_ORB},
    replay as hrec,
    world::World,
};
use horizon_core::{geometry::Vec3, paletted::PalettedContainer};
use horizon_world::registry::BlockStateId;

use super::{Game, Screen, perspective};

/// One recorded entity's identity plus its latest two poses (for the
/// renderer's own previous/position interpolation).
struct Pose {
    class: u8,
    name: String,
    aux: u32,
    cur: Option<hrec::EntityTick>,
    prev: Option<hrec::EntityTick>,
    /// Travel total that fakes limb swing while gliding between poses.
    limb: f32,
}

#[derive(Clone, Copy)]
struct CamPose {
    eye: [f64; 3],
    yaw: f32,
    pitch: f32,
}

pub(super) struct ReplaySession {
    reader: hrec::Reader,
    /// Stage C export state while this replay renders to an MP4.
    export: Option<ExportState>,
    /// v1 recordings carry no biome data; sections default to plains.
    version1: bool,
    plains: u32,
    tick: u64,
    speed: f64,
    paused: bool,
    finished: bool,
    step_debt: f64,
    sky_light: bool,
    light: LightTables,
    poses: HashMap<u32, Pose>,
    cam_prev: CamPose,
    cam_cur: CamPose,
    /// Progress from `cam_prev` to `cam_cur` in recorded ticks.
    cam_alpha: f64,
    cam_last: Instant,
    saved_world: World,
    saved_mobs: Vec<Mob>,
    saved_dropped: Vec<ItemEntity>,
    saved_orbs: Vec<ExperienceOrb>,
    saved_camera: perspective::CameraType,
    saved_yaw: f32,
    saved_pitch: f32,
    saved_selected: usize,
}

/// One button of the on-screen replay control bar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplayBarBtn {
    PausePlay,
    Speed,
    Stop,
    CancelExport,
}

/// Stage C: a fixed-timestep MP4 render of the running replay. The wall
/// clock is ignored; export frame `n` lands on recorded tick `n * 20 / fps`
/// exactly, so the video is smooth no matter how slow the phone renders.
struct ExportState {
    encoder: VideoEncoder,
    fps: u32,
    frame: u64,
    /// Exact interpolation factor for the frame being rendered.
    alpha: f64,
    sender: std::sync::mpsc::Sender<Vec<u8>>,
    receiver: std::sync::mpsc::Receiver<Vec<u8>>,
    out: PathBuf,
}

fn lerp_degrees(a: f32, b: f32, t: f64) -> f32 {
    let mut d = (b - a) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    a + d * t as f32
}

fn vec3_of(pos: [f32; 3]) -> Vec3 {
    Vec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
}

impl Game<'_> {
    /// Handles a `/replay`-family chat command; true when it was ours.
    pub(super) fn replay_command(&mut self, command: &str) -> bool {
        let mut words = command.split_whitespace();
        if !matches!(words.next(), Some("replay") | Some("rep")) {
            return false;
        }
        match words.next() {
            None => self.replay_list(),
            Some("play") => match words.next() {
                Some(name) => self.replay_start_named(name),
                None => self.replay_chat("Usage: /replay play <name> (/replay lists recordings)."),
            },
            Some("export") => {
                let name = words.next();
                let fps = match words.next() {
                    None | Some("60") => Some(60),
                    Some("120") => Some(120),
                    _ => None,
                };
                match (name, fps) {
                    (Some(name), Some(fps)) => self.replay_export_start(name, fps),
                    _ => self.replay_chat("Usage: /replay export <name> [60|120]."),
                }
            }
            Some("stop") => {
                if self.replay.is_some() {
                    self.replay_stop();
                } else {
                    self.replay_chat("No replay is running.");
                }
            }
            Some("pause") => {
                if self.replay.as_ref().is_some_and(|s| s.export.is_some()) {
                    self.replay_chat("The export renders by itself. /replay stop cancels it.");
                } else {
                    if let Some(s) = &mut self.replay {
                        s.paused = true;
                    }
                    if self.replay.is_some() {
                        self.replay_chat("Replay paused. /replay resume continues.");
                    } else {
                        self.replay_chat("No replay is running.");
                    }
                }
            }
            Some("resume") => {
                if self.replay.as_ref().is_some_and(|s| s.export.is_some()) {
                    self.replay_chat("The export renders by itself. /replay stop cancels it.");
                } else {
                    if let Some(s) = &mut self.replay {
                        s.paused = false;
                    }
                    if self.replay.is_some() {
                        self.replay_chat("Replay resumed.");
                    } else {
                        self.replay_chat("No replay is running.");
                    }
                }
            }
            Some("speed") => match words.next().and_then(|w| w.parse::<f64>().ok()) {
                Some(_) if self.replay.as_ref().is_some_and(|s| s.export.is_some()) => {
                    self.replay_chat("The export renders by itself. /replay stop cancels it.");
                }
                Some(v) if (0.1..=8.0).contains(&v) => {
                    if let Some(s) = &mut self.replay {
                        s.speed = v;
                    }
                    self.replay_chat(format!("Replay speed {v}x."));
                }
                _ => self.replay_chat("Usage: /replay speed <0.5|1|2|4>."),
            },
            Some(name) => self.replay_start_named(name),
        }
        true
    }

    fn replay_list(&mut self) {
        let dir = match std::env::current_dir() {
            Ok(dir) => dir.join("recordings"),
            Err(error) => {
                self.replay_chat(format!("Replay failed: {error}"));
                return;
            }
        };
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                    .filter(|n| n.ends_with(".hrec"))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        if names.is_empty() {
            self.replay_chat("No recordings yet. /record start makes one.");
            return;
        }
        self.replay_chat(format!("{} recording(s). /replay play <name>:", names.len()));
        for name in names.iter().take(8) {
            self.replay_chat(format!("  {name}"));
        }
        if names.len() > 8 {
            self.replay_chat(format!("  ... and {} more", names.len() - 8));
        }
    }

    pub(super) fn replay_start_named(&mut self, name: &str) {
        let dir = match std::env::current_dir() {
            Ok(dir) => dir.join("recordings"),
            Err(error) => {
                self.replay_chat(format!("Replay failed: {error}"));
                return;
            }
        };
        let candidates = [dir.join(name), dir.join(format!("{name}.hrec"))];
        let Some(path) = candidates.iter().find(|p| p.is_file()) else {
            self.replay_chat(format!("No recording named {name}. /replay lists them."));
            return;
        };
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.replay_start(path.to_path_buf(), &label);
    }

    fn replay_start(&mut self, path: PathBuf, label: &str) {
        if self.replay.is_some() {
            self.replay_chat("A replay is already running. /replay stop ends it.");
            return;
        }
        if self.recorder.is_some() {
            self.replay_chat("Stop recording first (/record stop).");
            return;
        }
        if self.remote.is_some() && self.integrated.is_none() {
            self.replay_chat("Replays work in single player worlds for now.");
            return;
        }
        if self.player.is_none() {
            return;
        }
        let (header, reader) = match hrec::Reader::open(&path) {
            Ok(ok) => ok,
            Err(error) => {
                self.replay_chat(format!("Replay failed to open: {error}"));
                return;
            }
        };
        let air = self.res.facts().air;
        let sky_light = self.world.shape.sky_light;
        let plains = u32::from(world_biomes!(self).id("minecraft:plains"));
        let light = LightTables::new(self.res.facts());
        let saved_world = std::mem::replace(&mut self.world, World::new(air, 0));
        self.tick_chunks.clear();
        self.sync_tick_chunks();
        // The integrated server idles while the replay drives the client.
        self.agent.hold_server = true;
        if let Some(server) = &self.integrated {
            server.call(|g| g.agent.hold_server = true);
        }
        self.replay = Some(ReplaySession {
            reader,
            export: None,
            version1: header.version < 2,
            plains,
            tick: 0,
            speed: 1.0,
            paused: false,
            finished: false,
            step_debt: 0.0,
            sky_light,
            light,
            poses: HashMap::new(),
            cam_prev: CamPose {
                eye: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
            },
            cam_cur: CamPose {
                eye: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
            },
            cam_alpha: 0.0,
            cam_last: Instant::now(),
            saved_world,
            saved_mobs: std::mem::take(&mut self.mobs),
            saved_dropped: std::mem::take(&mut self.dropped),
            saved_orbs: std::mem::take(&mut self.orbs),
            saved_camera: self.camera_type,
            saved_yaw: self.yaw,
            saved_pitch: self.pitch,
            saved_selected: self.selected,
        });
        // The recording is a POV: watch it in first person.
        self.camera_type = perspective::CameraType::FirstPerson;
        self.replay_chat(format!(
            "Replay started: {label}. /replay pause, /replay speed <0.5|1|2|4>, /replay stop."
        ));
    }

    pub(super) fn replay_stop(&mut self) {
        let Some(mut session) = self.replay.take() else {
            return;
        };
        if let Some(mut export) = session.export.take() {
            if export.encoder.abort().is_ok() {
                self.replay_chat("Export cancelled; the partial video was removed.");
            }
        }
        self.world = session.saved_world;
        self.mobs = session.saved_mobs;
        self.dropped = session.saved_dropped;
        self.orbs = session.saved_orbs;
        self.camera_type = session.saved_camera;
        self.yaw = session.saved_yaw;
        self.pitch = session.saved_pitch;
        self.selected = session.saved_selected;
        self.tick_chunks.clear();
        self.sync_tick_chunks();
        self.agent.hold_server = false;
        if let Some(server) = &self.integrated {
            server.call(|g| g.agent.hold_server = false);
        }
        self.replay_chat("Replay stopped.");
    }

    /// The replay's tick replacement: consumes recorded ticks at the
    /// current speed. Runs instead of the normal tick while replaying.
    pub(super) fn replay_tick(&mut self) {
        let steps = {
            let Some(session) = &mut self.replay else {
                return;
            };
            if session.paused || session.finished || session.export.is_some() {
                return;
            }
            // A slow read (big chunk batch) must never spiral.
            session.step_debt = (session.step_debt + session.speed).min(80.0);
            let steps = session.step_debt.floor() as u32;
            session.step_debt -= f64::from(steps);
            steps
        };
        for _ in 0..steps {
            if !self.replay_step() {
                break;
            }
        }
    }

    /// Reads records until one Tick has been applied; false when the
    /// recording ended or broke.
    fn replay_step(&mut self) -> bool {
        loop {
            let record = {
                let Some(session) = &mut self.replay else {
                    return false;
                };
                session.reader.next()
            };
            match record {
                Err(error) => {
                    if self.replay.as_ref().is_some_and(|s| s.export.is_some()) {
                        self.replay_abort_export(format!("read failed: {error}"));
                        return false;
                    }
                    self.replay_stop();
                    self.replay_chat(format!("Replay read failed: {error}"));
                    return false;
                }
                Ok(None) => {
                    if self.replay.as_ref().is_some_and(|s| s.export.is_some()) {
                        self.replay_export_finish();
                        return false;
                    }
                    if let Some(session) = &mut self.replay {
                        session.finished = true;
                    }
                    self.replay_chat("Replay finished. /replay stop exits the replay.");
                    return false;
                }
                Ok(Some(hrec::Record::Chunk(chunk))) => self.replay_install_chunk(&chunk),
                Ok(Some(hrec::Record::Spawn(spawn))) => {
                    if let Some(s) = &mut self.replay {
                        s.poses.insert(
                            spawn.id,
                            Pose {
                                class: spawn.class,
                                name: spawn.name,
                                aux: spawn.aux,
                                cur: None,
                                prev: None,
                                limb: 0.0,
                            },
                        );
                    }
                }
                Ok(Some(hrec::Record::Despawn(id))) => {
                    if let Some(s) = &mut self.replay {
                        s.poses.remove(&id);
                    }
                }
                Ok(Some(hrec::Record::Tick(tick))) => {
                    self.replay_apply_tick(*tick);
                    return true;
                }
            }
        }
    }

    fn replay_apply_tick(&mut self, td: hrec::TickData) {
        self.world.game_time = td.game_time;
        self.world.day_time = td.game_time.rem_euclid(24000);
        self.world.weather.raining = td.raining;
        self.world.weather.thundering = td.thundering;
        for ((x, y, z), state) in &td.block_changes {
            // Chunks outside the recording's resident set reject the write;
            // that is expected at the edges.
            let _ = self
                .world
                .set_with_visibility(*x, *y, *z, BlockStateId(*state), false);
        }
        if let Some(s) = &mut self.replay {
            for et in &td.entities {
                if let Some(p) = s.poses.get_mut(&et.id) {
                    p.prev = p.cur.take();
                    p.cur = Some(et.clone());
                }
            }
            s.cam_prev = s.cam_cur;
            s.cam_cur = CamPose {
                eye: td.eye,
                yaw: td.yaw,
                pitch: td.pitch,
            };
            if s.tick == 0 {
                s.cam_prev = s.cam_cur;
            }
            s.cam_alpha = (s.cam_alpha - 1.0).max(-1.0);
            s.tick += 1;
        }
        // The HUD hotbar, hand and audio listener read the player state.
        self.selected = td.selected as usize;
        self.yaw = td.yaw;
        self.pitch = td.pitch;
        self.view.eye = td.eye;
        self.view.eye_rotation = [td.yaw, td.pitch];
        self.rebuild_replay_entities();
    }

    /// Rebuilds the client-side entity lists from the recorded poses;
    /// previous/position pairs keep the renderer interpolating.
    fn rebuild_replay_entities(&mut self) {
        let Some(session) = &mut self.replay else {
            return;
        };
        let mut poses = std::mem::take(&mut session.poses);
        self.mobs.clear();
        self.dropped.clear();
        self.orbs.clear();
        for (id, pose) in &mut poses {
            let Some(cur) = &pose.cur else {
                continue;
            };
            let position = vec3_of(cur.pos);
            let (previous, previous_yaw, previous_head_yaw, previous_head_pitch) = match &pose.prev
            {
                Some(p) => (vec3_of(p.pos), p.yaw, p.head_yaw, p.head_pitch),
                None => (position, cur.yaw, cur.head_yaw, cur.head_pitch),
            };
            let travel = ((position.x - previous.x).powi(2)
                + (position.y - previous.y).powi(2)
                + (position.z - previous.z).powi(2))
            .sqrt() as f32;
            match pose.class {
                CLASS_MOB => {
                    // The local player is never a mob; other players do not
                    // exist in a single player recording.
                    let Some(kind) = self.res.mob_types().get(pose.name.as_str()).cloned()
                    else {
                        continue;
                    };
                    let mut mob = Mob::new(*id, kind, position, cur.yaw);
                    mob.previous = previous;
                    mob.velocity = Vec3::new(
                        position.x - previous.x,
                        position.y - previous.y,
                        position.z - previous.z,
                    );
                    mob.previous_yaw = previous_yaw;
                    mob.head_yaw = cur.head_yaw;
                    mob.previous_head_yaw = previous_head_yaw;
                    mob.head_pitch = cur.head_pitch;
                    mob.previous_head_pitch = previous_head_pitch;
                    mob.on_ground = cur.flags & 1 != 0;
                    mob.hurt_time = if cur.flags & 2 != 0 { 10 } else { 0 };
                    mob.death_time = if cur.flags & 4 != 0 { 1 } else { 0 };
                    mob.health = cur.health;
                    pose.limb += travel * 0.6;
                    mob.limb_position = pose.limb;
                    mob.limb_speed = travel;
                    mob.previous_limb_speed = travel;
                    self.mobs.push(mob);
                }
                CLASS_ITEM => {
                    self.dropped.push(ItemEntity {
                        health: 5,
                        fire_ticks: 0,
                        id: *id,
                        stack: ItemStack {
                            item: Arc::from(pose.name.as_str()),
                            count: pose.aux.max(1),
                            damage: 0,
                            extra: None,
                        },
                        thrower: None,
                        target: None,
                        position,
                        previous,
                        velocity: Vec3::ZERO,
                        on_ground: cur.flags & 1 != 0,
                        age: 0,
                        pickup_delay: 0,
                        bob_offset: (*id % 97) as f32 * 0.1,
                        ticks: 0,
                        needs_sync: false,
                    });
                }
                CLASS_ORB => {
                    self.orbs.push(ExperienceOrb {
                        id: *id,
                        position,
                        previous,
                        velocity: Vec3::ZERO,
                        value: pose.aux,
                        age: 0,
                        on_ground: cur.flags & 1 != 0,
                        count: 1,
                        ticks: 0,
                        health: 5,
                    });
                }
                _ => {}
            }
        }
        if let Some(session) = &mut self.replay {
            session.poses = poses;
        }
    }

    fn replay_install_chunk(&mut self, cd: &hrec::ChunkData) {
        let Some(session) = &self.replay else {
            return;
        };
        let (version1, plains) = (session.version1, session.plains);
        let Ok(layout) = ColumnLayout::new(cd.min_y, (cd.sections.len() * 16) as i32) else {
            return;
        };
        let mut chunk = Chunk::with_layout(cd.cx, cd.cz, layout);
        for (i, sd) in cd.sections.iter().enumerate() {
            let mut section = Section::default();
            section.blocks = match &sd.blocks {
                Ok(uniform) => PalettedContainer::new(block_strategy(), *uniform),
                Err(full) => PalettedContainer::from_values(block_strategy(), &full[..]),
            };
            section.biomes = match &sd.biomes {
                Ok(uniform) => {
                    PalettedContainer::new(BIOME_STRATEGY, if version1 { plains } else { *uniform })
                }
                Err(full) => PalettedContainer::from_values(BIOME_STRATEGY, &full[..]),
            };
            if i < chunk.sections.len() {
                chunk.sections[i] = Arc::new(section);
            }
        }
        self.world.chunks.insert((cd.cx, cd.cz), Arc::new(chunk));
        // Light the new column and re-light its neighbours against it.
        for dx in -1..=1 {
            for dz in -1..=1 {
                self.relight_column(cd.cx + dx, cd.cz + dz);
            }
        }
    }

    fn relight_column(&mut self, cx: i32, cz: i32) {
        let Self { replay, world, .. } = self;
        let Some(session) = replay else {
            return;
        };
        if !world.chunks.contains_key(&(cx, cz)) {
            return;
        }
        let g = |dx: i32, dz: i32| world.chunks.get(&(cx + dx, cz + dz)).map(|a| &**a);
        let region: [[Option<&Chunk>; 3]; 3] = [
            [g(-1, -1), g(0, -1), g(1, -1)],
            [g(-1, 0), g(0, 0), g(1, 0)],
            [g(-1, 1), g(0, 1), g(1, 1)],
        ];
        let lights = light::light_chunk(&region, &session.light, session.sky_light);
        if let Some(arc) = world.chunks.get_mut(&(cx, cz)) {
            let chunk = Arc::make_mut(arc);
            light::apply_lighting(chunk, lights);
            chunk.lit = true;
        }
    }

    /// The recorded POV camera, smoothed by wall clock between recorded
    /// ticks so any speed stays fluid.
    pub(super) fn replay_camera(&mut self) -> Option<(glam::DVec3, f32, f32)> {
        let session = self.replay.as_mut()?;
        let a = if let Some(export) = &session.export {
            // Fixed timestep: the exact frame position, no wall clock.
            export.alpha
        } else {
            if !session.paused && !session.finished {
                let dt = session.cam_last.elapsed().as_secs_f64();
                session.cam_alpha += dt * 20.0 * session.speed;
            }
            session.cam_last = Instant::now();
            session.cam_alpha.clamp(0.0, 1.0)
        };
        let (p, c) = (&session.cam_prev, &session.cam_cur);
        let eye = glam::DVec3::new(
            p.eye[0] + (c.eye[0] - p.eye[0]) * a,
            p.eye[1] + (c.eye[1] - p.eye[1]) * a,
            p.eye[2] + (c.eye[2] - p.eye[2]) * a,
        );
        Some((
            eye,
            lerp_degrees(p.yaw, c.yaw, a),
            p.pitch + (c.pitch - p.pitch) * a as f32,
        ))
    }

    /// One HUD status line while a replay runs.
    pub(super) fn replay_status(&self) -> Option<String> {
        let s = self.replay.as_ref()?;
        let secs = s.tick / 20;
        if let Some(export) = &s.export {
            return Some(format!(
                "EXPORT {} frames ({:02}:{:02} at {}fps)",
                export.frame,
                secs / 60,
                secs % 60,
                export.fps
            ));
        }
        let state = if s.paused {
            "paused"
        } else if s.finished {
            "ended"
        } else {
            "playing"
        };
        let speed = if s.speed == s.speed.floor() {
            format!("{}", s.speed as u32)
        } else {
            format!("{}", s.speed)
        };
        Some(format!(
            "REPLAY {state} {:02}:{:02} {speed}x",
            secs / 60,
            secs % 60
        ))
    }

    /// Stage D: the on-screen replay control bar, as (x, y, width,
    /// label, action) rows under the status line. Small buttons that stay
    /// clear of the touch controls at the screen's bottom.
    pub(super) fn replay_bar_buttons(&self) -> Vec<(f32, f32, f32, String, ReplayBarBtn)> {
        let Some(session) = &self.replay else {
            return Vec::new();
        };
        if session.export.is_some() {
            return vec![(4.0, 26.0, 56.0, "Cancel".to_string(), ReplayBarBtn::CancelExport)];
        }
        let pause = if session.paused { "Play" } else { "Pause" };
        let speed = if session.speed == session.speed.floor() {
            format!("{}x", session.speed as u32)
        } else {
            format!("{}x", session.speed)
        };
        vec![
            (4.0, 26.0, 44.0, pause.to_string(), ReplayBarBtn::PausePlay),
            (52.0, 26.0, 36.0, speed, ReplayBarBtn::Speed),
            (92.0, 26.0, 38.0, "Stop".to_string(), ReplayBarBtn::Stop),
        ]
    }

    /// Draws the bar into the HUD (called with the status line).
    pub(super) fn draw_replay_bar(
        &self,
        batch: &mut horizon_client::hud::HudBatch,
        atlas: &horizon_client::hud::HudAtlas,
    ) {
        for (x, y, w, label, _) in self.replay_bar_buttons() {
            let hover = horizon_client::ui::hovered(self.cursor, x, y, w, 20.0);
            horizon_client::ui::button(
                batch,
                atlas,
                x,
                y,
                w,
                20.0,
                &horizon_client::text::Text::literal(label),
                true,
                hover,
            );
        }
    }

    /// A tap on the in-game screen at HUD coordinates: true when the bar
    /// consumed it (gameplay input must not see it).
    pub(super) fn replay_bar_tap(&mut self, x: f32, y: f32) -> bool {
        let hit = self
            .replay_bar_buttons()
            .into_iter()
            .find(|(bx, by, bw, _, _)| {
                horizon_client::ui::hovered((x, y), *bx, *by, *bw, 20.0)
            })
            .map(|(_, _, _, _, btn)| btn);
        let Some(btn) = hit else {
            return false;
        };
        self.audio.play_button_click();
        match btn {
            ReplayBarBtn::PausePlay => {
                if let Some(s) = &mut self.replay {
                    s.paused = !s.paused;
                }
            }
            // 1x -> 2x -> 4x -> 0.5x -> 1x, like the speed command.
            ReplayBarBtn::Speed => {
                if let Some(s) = &mut self.replay {
                    s.speed = if s.speed == 1.0 {
                        2.0
                    } else if s.speed == 2.0 {
                        4.0
                    } else if s.speed == 4.0 {
                        0.5
                    } else {
                        1.0
                    };
                }
            }
            ReplayBarBtn::Stop | ReplayBarBtn::CancelExport => self.replay_stop(),
        }
        true
    }

    /// `/replay export <name> [60|120]`: replays the recording from the
    /// start and renders every frame into an MP4 next to the recording.
    pub(super) fn replay_export_start(&mut self, name: &str, fps: u32) {
        if self.replay.is_some() {
            self.replay_chat("A replay is already running. /replay stop ends it.");
            return;
        }
        if self.recorder.is_some() {
            self.replay_chat("Stop recording first (/record stop).");
            return;
        }
        let dir = match std::env::current_dir() {
            Ok(dir) => dir.join("recordings"),
            Err(error) => {
                self.replay_chat(format!("Replay failed: {error}"));
                return;
            }
        };
        let base = name.strip_suffix(".hrec").unwrap_or(name);
        let path = dir.join(format!("{base}.hrec"));
        if !path.is_file() {
            self.replay_chat(format!("No recording named {base}. /replay lists them."));
            return;
        }
        let out = dir.join(format!("{base}-{fps}fps.mp4"));
        self.replay_start(path, &format!("{base}.hrec"));
        // replay_start refused (remote world, bad file, ...): no export.
        if self.replay.is_none() {
            return;
        }
        let size = self
            .renderer
            .as_ref()
            .map(|r| (r.config.width, r.config.height));
        let Some((width, height)) = size else {
            self.replay_chat("Export needs the renderer.");
            self.replay_stop();
            return;
        };
        match VideoEncoder::new(&out, width, height, fps) {
            Ok(encoder) => {
                let (sender, receiver) = std::sync::mpsc::channel();
                if let Some(session) = &mut self.replay {
                    session.export = Some(ExportState {
                        encoder,
                        fps,
                        frame: 0,
                        alpha: 0.0,
                        sender,
                        receiver,
                        out,
                    });
                }
                self.replay_chat(format!(
                    "Exporting at {fps} fps. The replay renders as fast as the phone can; /replay stop cancels."
                ));
            }
            Err(error) => {
                self.replay_chat(format!("Export failed to start: {error}"));
                self.replay_stop();
            }
        }
    }

    /// True while a replay renders to video; the game loop uses it to hand
    /// the export its exact frame alpha and an empty HUD.
    /// True while an export renders: the recorder's own chrome (status
    /// line, button bar, REC marker) stays out of the HUD so the MP4 looks
    /// like a screen recording of the gameplay itself.
    pub(super) fn replay_exporting(&self) -> bool {
        self.replay.as_ref().is_some_and(|s| s.export.is_some())
    }

    pub(super) fn replay_export_alpha(&self) -> Option<f64> {
        self.replay.as_ref()?.export.as_ref().map(|e| e.alpha)
    }

    /// Advances the recording to the exact tick of the export frame about
    /// to render, then arms the renderer's raw-frame readback. Runs at the
    /// head of `Game::render`; the recording's end finishes the export.
    pub(super) fn replay_export_prepare(&mut self) {
        let (target, need) = {
            let Some(session) = &self.replay else {
                return;
            };
            let Some(export) = &session.export else {
                return;
            };
            let target = export.frame as f64 * 20.0 / f64::from(export.fps);
            // The frame interpolates floor(target) -> floor(target)+1, so
            // both recorded ticks must be consumed first.
            (target, target.floor() as u64 + 2)
        };
        while self.replay.as_ref().is_some_and(|s| s.tick < need) {
            if !self.replay_step() {
                // The recording ended or broke: replay_step finished or
                // aborted the export already.
                return;
            }
        }
        let alpha = target.fract();
        let sender = {
            let Some(session) = &mut self.replay else {
                return;
            };
            session.cam_alpha = alpha;
            let Some(export) = &mut session.export else {
                return;
            };
            export.alpha = alpha;
            export.sender.clone()
        };
        if let Some(renderer) = &mut self.renderer {
            renderer.raw_frame = Some(sender);
        }
    }

    /// Takes the frame the renderer just read back and encodes it. Runs
    /// right after `renderer.render` while an export is active.
    pub(super) fn replay_export_capture(&mut self) {
        enum Outcome {
            Encoded(u64, u32),
            Failed(String),
            Timeout,
        }
        let outcome = 'outcome: {
            let Some(session) = &mut self.replay else {
                return;
            };
            let Some(export) = &mut session.export else {
                return;
            };
            let pixels = match export
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
            {
                Ok(pixels) => pixels,
                Err(_) => break 'outcome Outcome::Timeout,
            };
            let pts = export.frame * 1_000_000 / u64::from(export.fps);
            match export.encoder.encode_frame(&pixels, pts) {
                Ok(()) => {
                    export.frame += 1;
                    Outcome::Encoded(export.frame, export.fps)
                }
                Err(error) => Outcome::Failed(error.to_string()),
            }
        };
        match outcome {
            Outcome::Encoded(frame, fps)
                if frame % (u64::from(fps) * 20) == 0 =>
            {
                self.replay_chat(format!("Export: {frame} frames encoded."));
            }
            Outcome::Encoded(..) => {}
            Outcome::Failed(error) => {
                self.replay_abort_export(format!("encode failed: {error}"));
            }
            Outcome::Timeout => {
                self.replay_abort_export("the renderer never delivered a frame".to_string());
            }
        }
    }

    /// The recording ended mid-export: flush the video, keep it, and put
    /// the world back.
    fn replay_export_finish(&mut self) {
        let (result, frame, out) = {
            let Some(session) = &mut self.replay else {
                return;
            };
            let Some(mut export) = session.export.take() else {
                return;
            };
            let result = if export.frame == 0 {
                export
                    .encoder
                    .abort()
                    .and_then(|_| Err(std::io::Error::other("recording too short to export")))
            } else {
                export.encoder.finish()
            };
            (result, export.frame, export.out.clone())
        };
        match result {
            Ok(()) => {
                self.replay_chat(format!(
                    "Export saved: {} ({frame} frames).",
                    out.display()
                ));
            }
            Err(error) => {
                self.replay_chat(format!("Export failed: {error}"));
            }
        }
        self.replay_stop();
    }

    /// Drops the partial video and exits the replay after an export broke.
    fn replay_abort_export(&mut self, why: String) {
        {
            let Some(session) = &mut self.replay else {
                return;
            };
            if let Some(mut export) = session.export.take() {
                let _ = export.encoder.abort();
            }
        }
        self.replay_stop();
        self.replay_chat(format!("Export cancelled ({why}); the partial video was removed."));
    }

    fn replay_chat(&mut self, message: impl Into<String>) {
        let focused = self.screen == Screen::Chat;
        self.ui.chat.add(
            &self.gui.atlas,
            horizon_client::text::Text::literal(message),
            None,
            horizon_client::chat::ChatSource::Client,
            self.ticks,
            focused,
        );
    }
}
