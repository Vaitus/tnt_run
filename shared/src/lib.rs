use serde::{Deserialize, Serialize};

// ----- arena layout -----
pub const COLS: usize = 30;
pub const ROWS: usize = 4;
pub const TILE_W: f32 = 48.0;
pub const TILE_H: f32 = 20.0;
pub const LAYER_H: f32 = 150.0;

// ----- timing -----
pub const TICK_HZ: f32 = 30.0;
pub const DT: f32 = 1.0 / TICK_HZ;
pub const FUSE_SECS: f32 = 1.2;
pub const COUNTDOWN_SECS: f32 = 3.0;
pub const ROUND_OVER_SECS: f32 = 4.0;

// ----- physics -----
pub const GRAVITY: f32 = 1500.0;
pub const MAX_FALL_SPEED: f32 = 1200.0;
pub const MOVE_SPEED: f32 = 270.0;
pub const JUMP_VEL: f32 = 640.0;
/// Extra downward acceleration applied while rising with jump released. This is
/// what makes jump height variable: tap for a short hop, hold for the full arc.
pub const JUMP_CUT_GRAVITY: f32 = 2800.0;
/// Grace window after walking off a ledge during which a jump still fires.
pub const COYOTE_SECS: f32 = 0.10;
/// A jump pressed this long before landing still fires on touchdown.
pub const JUMP_BUFFER_SECS: f32 = 0.12;
pub const PLAYER_HALF_W: f32 = 12.0;
pub const PLAYER_HALF_H: f32 = 16.0;
pub const KILL_Y: f32 = -180.0;
/// How far above an exploding tile the blast still kills.
pub const BLAST_REACH: f32 = 40.0;

pub fn arena_half_width() -> f32 {
    COLS as f32 * TILE_W / 2.0
}

pub fn tile_center(col: usize, row: usize) -> (f32, f32) {
    let x = (col as f32 - COLS as f32 / 2.0 + 0.5) * TILE_W;
    let y = row as f32 * LAYER_H;
    (x, y)
}

pub fn tile_index(col: usize, row: usize) -> usize {
    row * COLS + col
}

pub fn col_at(x: f32) -> Option<usize> {
    let c = (x / TILE_W + COLS as f32 / 2.0).floor();
    if c < 0.0 || c >= COLS as f32 {
        None
    } else {
        Some(c as usize)
    }
}

// ----- tile byte encoding used in snapshots -----
pub const T_EMPTY: u8 = 0;
pub const T_SOLID: u8 = 1;
pub const T_GONE: u8 = 2;
const T_ARMED_BASE: u8 = 10;

pub fn encode_armed(frac_remaining: f32) -> u8 {
    T_ARMED_BASE + (frac_remaining.clamp(0.0, 1.0) * 100.0) as u8
}

pub enum DecodedTile {
    Empty,
    Solid,
    Gone,
    Armed { frac_remaining: f32 },
}

pub fn decode_tile(b: u8) -> DecodedTile {
    match b {
        T_EMPTY => DecodedTile::Empty,
        T_SOLID => DecodedTile::Solid,
        T_GONE => DecodedTile::Gone,
        _ => DecodedTile::Armed {
            frac_remaining: b.saturating_sub(T_ARMED_BASE) as f32 / 100.0,
        },
    }
}

// ----- player physics -----
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct PlayerBody {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub grounded: bool,
    /// Seconds of coyote time left after leaving the ground (server-only feel state).
    pub coyote: f32,
    /// Seconds left on a buffered jump press (server-only feel state).
    pub jump_buffer: f32,
    /// Whether jump was held last tick, for rising-edge press detection.
    pub jump_held: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct InputState {
    pub left: bool,
    pub right: bool,
    pub jump: bool,
}

/// Advance one fixed tick. `standable(col, row)` says whether that tile can be
/// stood on. Tiles are one-way platforms: you only collide when falling onto
/// their top edge. Returns the tiles the player ends the tick standing on.
pub fn step_player(
    b: &mut PlayerBody,
    inp: &InputState,
    standable: impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let dir = (inp.right as i8 - inp.left as i8) as f32;
    b.vx = dir * MOVE_SPEED;

    // Buffer a fresh press so it can fire on landing; tick down the feel timers.
    if inp.jump && !b.jump_held {
        b.jump_buffer = JUMP_BUFFER_SECS;
    }
    b.jump_held = inp.jump;
    b.coyote = (b.coyote - DT).max(0.0);
    b.jump_buffer = (b.jump_buffer - DT).max(0.0);

    // Jump from the ground or within the coyote window. `inp.jump` keeps the
    // hold-to-rejump behavior; the buffer covers a press just before landing.
    let can_jump = b.grounded || b.coyote > 0.0;
    let wants_jump = inp.jump || b.jump_buffer > 0.0;
    if can_jump && wants_jump {
        b.vy = JUMP_VEL;
        b.grounded = false;
        b.coyote = 0.0;
        b.jump_buffer = 0.0;
    }

    b.vy = (b.vy - GRAVITY * DT).max(-MAX_FALL_SPEED);
    // Variable jump: releasing jump while still rising cuts the ascent short.
    if !inp.jump && b.vy > 0.0 {
        b.vy -= JUMP_CUT_GRAVITY * DT;
    }

    let prev_feet = b.y - PLAYER_HALF_H;
    let bound = arena_half_width() - PLAYER_HALF_W;
    b.x = (b.x + b.vx * DT).clamp(-bound, bound);
    b.y += b.vy * DT;
    b.grounded = false;

    let mut standing_on = Vec::new();
    if b.vy <= 0.0 {
        let feet = b.y - PLAYER_HALF_H;
        for row in (0..ROWS).rev() {
            let top = row as f32 * LAYER_H + TILE_H / 2.0;
            if prev_feet >= top - 0.01 && feet <= top {
                // Shrink by half a unit so brushing a tile's edge doesn't arm it.
                let c0 = col_at(b.x - PLAYER_HALF_W + 0.5);
                let c1 = col_at(b.x + PLAYER_HALF_W - 0.5);
                if let (Some(c0), Some(c1)) = (c0, c1) {
                    for col in c0..=c1 {
                        if standable(col, row) {
                            standing_on.push((col, row));
                        }
                    }
                }
                if !standing_on.is_empty() {
                    b.y = top + PLAYER_HALF_H;
                    b.vy = 0.0;
                    b.grounded = true;
                    break;
                }
            }
        }
    }
    // Keep coyote topped up while grounded so it counts down from full once airborne.
    if b.grounded {
        b.coyote = COYOTE_SECS;
    }
    standing_on
}

// ----- network protocol -----
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ClientMsg {
    Input(InputState),
    /// Toggle this player's lobby ready state.
    Ready(bool),
    Start,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ServerMsg {
    Welcome { id: u32 },
    Snapshot(Snapshot),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Snapshot {
    pub phase: Phase,
    pub players: Vec<PlayerInfo>,
    /// One byte per tile slot, row-major, see `decode_tile`.
    pub tiles: Vec<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Phase {
    Lobby,
    Countdown { secs: f32 },
    Playing,
    RoundOver { winner: Option<u32>, secs: f32 },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PlayerInfo {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub alive: bool,
    /// Lobby ready state (only meaningful in the Lobby/RoundOver phases).
    pub ready: bool,
    /// Rounds this player has won this session.
    pub wins: u32,
}
