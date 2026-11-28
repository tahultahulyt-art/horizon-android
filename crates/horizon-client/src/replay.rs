//! Stage B replay: reads a Stage A `.hrec` (crate::recorder writes them) back
//! into structured records. This module and `recorder.rs` are the only two
//! that know the byte layout: a format change touches them, never the
//! playback engine (game/replay.rs).
//!
//! The reader accepts v1 files (no biome data in CHUNK records) so
//! recordings made before v2 stay playable.

use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
};

use flate2::read::DeflateDecoder;

pub const TAG_TICK: u8 = 1;
pub const TAG_SPAWN: u8 = 2;
pub const TAG_DESPAWN: u8 = 3;
pub const TAG_CHUNK: u8 = 4;
pub const TAG_END: u8 = 5;

pub struct Header {
    pub version: u32,
    pub tick_rate: u32,
    pub started: u64,
    pub world: String,
}

pub struct TickData {
    pub game_time: i64,
    pub raining: bool,
    pub thundering: bool,
    pub eye: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub selected: u8,
    pub entities: Vec<EntityTick>,
    pub block_changes: Vec<((i32, i32, i32), u32)>,
}

#[derive(Clone)]
pub struct EntityTick {
    pub id: u32,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub head_yaw: f32,
    pub head_pitch: f32,
    pub flags: u8,
    pub health: f32,
}

pub struct SpawnData {
    pub id: u32,
    pub class: u8,
    pub aux: u32,
    pub name: String,
}

pub struct SectionData {
    pub blocks: Result<u32, Box<[u32; 4096]>>,
    pub biomes: Result<u32, Box<[u32; 64]>>,
}

pub struct ChunkData {
    pub cx: i32,
    pub cz: i32,
    pub min_y: i32,
    pub sections: Vec<SectionData>,
}

pub enum Record {
    Tick(Box<TickData>),
    Spawn(SpawnData),
    Despawn(u32),
    Chunk(Box<ChunkData>),
}

pub struct Reader {
    dec: DeflateDecoder<BufReader<File>>,
    version: u32,
    /// The END record's tick count once it was read.
    pub end_ticks: Option<u64>,
}

impl Reader {
    pub fn open(path: &Path) -> io::Result<(Header, Self)> {
        let file = File::open(path)?;
        let mut dec = DeflateDecoder::new(BufReader::new(file));
        let mut magic = [0u8; 4];
        dec.read_exact(&mut magic)?;
        if &magic != b"HREC" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not an .hrec file"));
        }
        let version = r32(&mut dec)?;
        if !(1..=2).contains(&version) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported .hrec version {version}"),
            ));
        }
        let tick_rate = r32(&mut dec)?;
        let started = r64(&mut dec)?;
        let name_len = r16(&mut dec)? as usize;
        let mut name = vec![0u8; name_len];
        dec.read_exact(&mut name)?;
        let world = String::from_utf8_lossy(&name).into_owned();
        Ok((
            Header {
                version,
                tick_rate,
                started,
                world,
            },
            Self {
                dec,
                version,
                end_ticks: None,
            },
        ))
    }

    /// The next record; None at END (its tick count lands in `end_ticks`)
    /// or a clean EOF.
    pub fn next(&mut self) -> io::Result<Option<Record>> {
        let mut tag = [0u8; 1];
        match self.dec.read_exact(&mut tag) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        match tag[0] {
            TAG_TICK => {
                let game_time = r64(&mut self.dec)? as i64;
                let mut weather = [0u8; 1];
                self.dec.read_exact(&mut weather)?;
                let mut eye = [0f64; 3];
                for v in &mut eye {
                    *v = rf64(&mut self.dec)?;
                }
                let yaw = rf32(&mut self.dec)?;
                let pitch = rf32(&mut self.dec)?;
                let mut selected = [0u8; 1];
                self.dec.read_exact(&mut selected)?;
                let count = r16(&mut self.dec)? as usize;
                let mut entities = Vec::with_capacity(count);
                for _ in 0..count {
                    let id = r32(&mut self.dec)?;
                    let mut pos = [0f32; 3];
                    for v in &mut pos {
                        *v = rf32(&mut self.dec)?;
                    }
                    entities.push(EntityTick {
                        id,
                        pos,
                        yaw: rf32(&mut self.dec)?,
                        head_yaw: rf32(&mut self.dec)?,
                        head_pitch: rf32(&mut self.dec)?,
                        flags: r8(&mut self.dec)?,
                        health: rf32(&mut self.dec)?,
                    });
                }
                let changes = r32(&mut self.dec)? as usize;
                let mut block_changes = Vec::with_capacity(changes);
                for _ in 0..changes {
                    let x = r32(&mut self.dec)? as i32;
                    let y = r32(&mut self.dec)? as i32;
                    let z = r32(&mut self.dec)? as i32;
                    let state = r32(&mut self.dec)?;
                    block_changes.push(((x, y, z), state));
                }
                Ok(Some(Record::Tick(Box::new(TickData {
                    game_time,
                    raining: weather[0] & 1 != 0,
                    thundering: weather[0] & 2 != 0,
                    eye,
                    yaw,
                    pitch,
                    selected: selected[0],
                    entities,
                    block_changes,
                }))))
            }
            TAG_SPAWN => {
                let id = r32(&mut self.dec)?;
                let class = r8(&mut self.dec)?;
                let aux = r32(&mut self.dec)?;
                let name_len = r16(&mut self.dec)? as usize;
                let mut name = vec![0u8; name_len];
                self.dec.read_exact(&mut name)?;
                Ok(Some(Record::Spawn(SpawnData {
                    id,
                    class,
                    aux,
                    name: String::from_utf8_lossy(&name).into_owned(),
                })))
            }
            TAG_DESPAWN => Ok(Some(Record::Despawn(r32(&mut self.dec)?))),
            TAG_CHUNK => {
                let cx = r32(&mut self.dec)? as i32;
                let cz = r32(&mut self.dec)? as i32;
                let min_y = r32(&mut self.dec)? as i32;
                let count = r8(&mut self.dec)? as usize;
                let mut sections = Vec::with_capacity(count);
                for _ in 0..count {
                    let blocks = read_table::<4096>(&mut self.dec)?;
                    // v1 files have no biome data: a uniform 0 stands in; the
                    // playback side replaces it with a plains biome id.
                    let biomes = if self.version >= 2 {
                        read_table::<64>(&mut self.dec)?
                    } else {
                        Ok(0)
                    };
                    sections.push(SectionData { blocks, biomes });
                }
                Ok(Some(Record::Chunk(Box::new(ChunkData {
                    cx,
                    cz,
                    min_y,
                    sections,
                }))))
            }
            TAG_END => {
                self.end_ticks = Some(r64(&mut self.dec)?);
                Ok(None)
            }
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown .hrec record tag {other}"),
            )),
        }
    }
}

fn read_table<const N: usize>(r: &mut impl Read) -> io::Result<Result<u32, Box<[u32; N]>>> {
    let uniform = r8(r)?;
    if uniform == 1 {
        return Ok(Ok(r32(r)?));
    }
    let mut full = Box::new([0u32; N]);
    for v in full.iter_mut() {
        *v = r32(r)?;
    }
    Ok(Err(full))
}

fn r8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn r16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}
fn r32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn r64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn rf32(r: &mut impl Read) -> io::Result<f32> {
    Ok(f32::from_bits(r32(r)?))
}
fn rf64(r: &mut impl Read) -> io::Result<f64> {
    Ok(f64::from_bits(r64(r)?))
}
