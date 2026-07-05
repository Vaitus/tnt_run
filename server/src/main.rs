use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use rand::{rngs::StdRng, Rng, SeedableRng};
use shared::*;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

enum Event {
    Joined(u32, mpsc::UnboundedSender<String>),
    Msg(u32, ClientMsg),
    Left(u32),
}

struct Player {
    tx: mpsc::UnboundedSender<String>,
    input: InputState,
    body: PlayerBody,
    alive: bool,
    ready: bool,
    wins: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum TileSt {
    Empty,
    Solid,
    Armed,
    Gone,
}

struct Tile {
    st: TileSt,
    fuse: f32,
}

enum GPhase {
    Lobby,
    Countdown(f32),
    Playing,
    RoundOver(Option<u32>, f32),
}

struct Game {
    players: HashMap<u32, Player>,
    tiles: Vec<Tile>,
    phase: GPhase,
    round: u64,
    round_starters: usize,
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("TNT_ADDR").unwrap_or_else(|_| "0.0.0.0:9001".into());
    let listener = TcpListener::bind(&addr).await.expect("failed to bind");
    println!("tnt_run server listening on ws://{addr}");

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();

    tokio::spawn({
        let ev_tx = ev_tx.clone();
        async move {
            let mut next_id = 1u32;
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let id = next_id;
                next_id += 1;
                tokio::spawn(handle_conn(stream, id, ev_tx.clone()));
            }
        }
    });

    let mut game = Game::new();
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs_f32(DT));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                game.tick();
                game.broadcast();
            }
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                game.handle(ev);
            }
        }
    }
}

async fn handle_conn(stream: TcpStream, id: u32, ev_tx: mpsc::UnboundedSender<Event>) {
    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let (mut sink, mut src) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let _ = ev_tx.send(Event::Joined(id, tx));

    let writer = tokio::spawn(async move {
        while let Some(s) = rx.recv().await {
            if sink.send(Message::Text(s.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = src.next().await {
        if let Message::Text(t) = msg {
            if let Ok(m) = serde_json::from_str::<ClientMsg>(t.as_str()) {
                let _ = ev_tx.send(Event::Msg(id, m));
            }
        }
    }
    let _ = ev_tx.send(Event::Left(id));
    writer.abort();
}

impl Game {
    fn new() -> Self {
        Self {
            players: HashMap::new(),
            tiles: (0..COLS * ROWS)
                .map(|_| Tile { st: TileSt::Empty, fuse: 0.0 })
                .collect(),
            phase: GPhase::Lobby,
            round: 0,
            round_starters: 0,
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Joined(id, tx) => {
                let _ = tx.send(serde_json::to_string(&ServerMsg::Welcome { id }).unwrap());
                self.players.insert(
                    id,
                    Player {
                        tx,
                        input: InputState::default(),
                        body: PlayerBody { x: 0.0, y: KILL_Y - 200.0, ..Default::default() },
                        alive: false,
                        ready: false,
                        wins: 0,
                    },
                );
                println!("player {id} joined ({} online)", self.players.len());
                // Newcomers start un-ready, so this only fires the round if the
                // others were already waiting on a now-satisfied roster.
                self.maybe_start();
            }
            Event::Msg(id, m) => match m {
                ClientMsg::Input(i) => {
                    if let Some(p) = self.players.get_mut(&id) {
                        p.input = i;
                    }
                }
                ClientMsg::Ready(r) => {
                    if let Some(p) = self.players.get_mut(&id) {
                        p.ready = r;
                    }
                    self.maybe_start();
                }
                ClientMsg::Start => {
                    if matches!(self.phase, GPhase::Lobby) && !self.players.is_empty() {
                        self.start_countdown();
                    }
                }
            },
            Event::Left(id) => {
                self.players.remove(&id);
                println!("player {id} left ({} online)", self.players.len());
                if self.players.is_empty() {
                    self.phase = GPhase::Lobby;
                }
                // A leaver might complete the ready roster for the remaining players.
                self.maybe_start();
            }
        }
    }

    fn start_countdown(&mut self) {
        self.round += 1;
        self.gen_map();
        self.round_starters = self.players.len();

        let mut ids: Vec<u32> = self.players.keys().copied().collect();
        ids.sort();
        let n = ids.len();
        for (i, id) in ids.into_iter().enumerate() {
            let frac = (i as f32 + 1.0) / (n as f32 + 1.0);
            let col = ((frac * (COLS as f32 - 1.0)).round() as usize).min(COLS - 1);
            // Guarantee solid footing under each spawn point.
            for c in col.saturating_sub(1)..=(col + 1).min(COLS - 1) {
                self.tiles[tile_index(c, ROWS - 1)].st = TileSt::Solid;
            }
            let (x, y) = tile_center(col, ROWS - 1);
            let p = self.players.get_mut(&id).unwrap();
            p.body = PlayerBody {
                x,
                y: y + TILE_H / 2.0 + PLAYER_HALF_H,
                grounded: true,
                ..Default::default()
            };
            p.alive = true;
            p.input = InputState::default();
        }
        self.phase = GPhase::Countdown(COUNTDOWN_SECS);
        println!("round {} starting with {} player(s)", self.round, n);
    }

    /// Start a round once 2+ players are all readied up. `Enter` (ClientMsg::Start)
    /// is the manual override that ignores readiness.
    fn maybe_start(&mut self) {
        if matches!(self.phase, GPhase::Lobby)
            && self.players.len() >= 2
            && self.players.values().all(|p| p.ready)
        {
            self.start_countdown();
        }
    }

    fn gen_map(&mut self) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        let mut rng = StdRng::seed_from_u64(self.round.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ nanos);
        for row in 0..ROWS {
            // Top (spawn) row is denser, lower rows have more gaps.
            let density = if row == ROWS - 1 { 0.95 } else { 0.85 };
            for col in 0..COLS {
                let st = if rng.gen_bool(density) { TileSt::Solid } else { TileSt::Empty };
                self.tiles[tile_index(col, row)] = Tile { st, fuse: 0.0 };
            }
        }
    }

    fn tick(&mut self) {
        match &mut self.phase {
            GPhase::Lobby => {}
            GPhase::Countdown(t) => {
                *t -= DT;
                if *t <= 0.0 {
                    self.phase = GPhase::Playing;
                }
            }
            GPhase::Playing => self.tick_playing(),
            GPhase::RoundOver(_, t) => {
                *t -= DT;
                if *t <= 0.0 {
                    self.phase = GPhase::Lobby;
                    // Ready state persists, so a full lobby loops straight into
                    // the next round; otherwise we wait in the lobby.
                    self.maybe_start();
                }
            }
        }
    }

    fn tick_playing(&mut self) {
        let tiles = &self.tiles;
        let mut to_arm: Vec<(usize, usize)> = Vec::new();
        for p in self.players.values_mut() {
            if !p.alive {
                continue;
            }
            let stood = step_player(&mut p.body, &p.input, |c, r| {
                matches!(tiles[tile_index(c, r)].st, TileSt::Solid | TileSt::Armed)
            });
            to_arm.extend(stood);
        }

        for (c, r) in to_arm {
            let t = &mut self.tiles[tile_index(c, r)];
            if t.st == TileSt::Solid {
                t.st = TileSt::Armed;
                t.fuse = FUSE_SECS;
            }
        }

        let mut exploded: Vec<usize> = Vec::new();
        for (i, t) in self.tiles.iter_mut().enumerate() {
            if t.st == TileSt::Armed {
                t.fuse -= DT;
                if t.fuse <= 0.0 {
                    t.st = TileSt::Gone;
                    exploded.push(i);
                }
            }
        }

        for i in exploded {
            let (col, row) = (i % COLS, i / COLS);
            let (cx, cy) = tile_center(col, row);
            let x0 = cx - TILE_W / 2.0 - 4.0;
            let x1 = cx + TILE_W / 2.0 + 4.0;
            let y0 = cy - TILE_H / 2.0;
            let y1 = cy + TILE_H / 2.0 + BLAST_REACH;
            for p in self.players.values_mut() {
                if !p.alive {
                    continue;
                }
                let overlaps = p.body.x + PLAYER_HALF_W > x0
                    && p.body.x - PLAYER_HALF_W < x1
                    && p.body.y + PLAYER_HALF_H > y0
                    && p.body.y - PLAYER_HALF_H < y1;
                if overlaps {
                    p.alive = false;
                }
            }
        }

        for p in self.players.values_mut() {
            if p.alive && p.body.y < KILL_Y {
                p.alive = false;
            }
        }

        let alive: Vec<u32> = self
            .players
            .iter()
            .filter(|(_, p)| p.alive)
            .map(|(id, _)| *id)
            .collect();
        if self.round_starters >= 2 {
            if alive.len() <= 1 {
                self.end_round(alive.first().copied());
            }
        } else if alive.is_empty() {
            // Solo practice round: ends when the lone player dies.
            self.end_round(None);
        }
    }

    fn end_round(&mut self, winner: Option<u32>) {
        if let Some(w) = winner {
            if let Some(p) = self.players.get_mut(&w) {
                p.wins += 1;
            }
        }
        self.phase = GPhase::RoundOver(winner, ROUND_OVER_SECS);
    }

    fn broadcast(&self) {
        let phase = match &self.phase {
            GPhase::Lobby => Phase::Lobby,
            GPhase::Countdown(t) => Phase::Countdown { secs: *t },
            GPhase::Playing => Phase::Playing,
            GPhase::RoundOver(w, t) => Phase::RoundOver { winner: *w, secs: *t },
        };
        let tiles = self
            .tiles
            .iter()
            .map(|t| match t.st {
                TileSt::Empty => T_EMPTY,
                TileSt::Solid => T_SOLID,
                TileSt::Gone => T_GONE,
                TileSt::Armed => encode_armed(t.fuse / FUSE_SECS),
            })
            .collect();
        let players = self
            .players
            .iter()
            .map(|(id, p)| PlayerInfo {
                id: *id,
                x: p.body.x,
                y: p.body.y,
                alive: p.alive,
                ready: p.ready,
                wins: p.wins,
            })
            .collect();
        let msg =
            serde_json::to_string(&ServerMsg::Snapshot(Snapshot { phase, players, tiles }))
                .unwrap();
        for p in self.players.values() {
            let _ = p.tx.send(msg.clone());
        }
    }
}
