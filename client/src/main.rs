use std::collections::HashSet;

use bevy::prelude::*;
use bevy::render::camera::ScalingMode;
use ewebsock::{Options, WsEvent, WsMessage, WsReceiver, WsSender};
use shared::*;

struct Net {
    sender: WsSender,
    receiver: WsReceiver,
}

#[derive(Resource, Default)]
struct GameView {
    my_id: Option<u32>,
    snap: Option<Snapshot>,
    last_input: InputState,
    connected: bool,
}

#[derive(Component)]
struct TileSprite(usize);

#[derive(Component)]
struct PlayerSprite(u32);

#[derive(Component)]
struct HudText;

/// Full-screen container for the centered lobby / round-over overlay.
#[derive(Component)]
struct LobbyPanel;

/// The text inside the lobby overlay (roster + scoreboard).
#[derive(Component)]
struct LobbyText;

fn main() {
    let url = server_url();
    let (sender, receiver) =
        ewebsock::connect(&url, Options::default()).expect("websocket connect failed");

    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "TNT Run".into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(Color::srgb(0.08, 0.09, 0.12)))
        .init_resource::<GameView>()
        .insert_non_send_resource(Net { sender, receiver })
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                net_recv,
                send_input,
                sync_tiles,
                sync_players,
                update_hud,
                update_lobby_panel,
            ),
        )
        .run();
}

fn server_url() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(u) = std::env::var("TNT_SERVER") {
            return u;
        }
        if let Some(u) = std::env::args().nth(1) {
            return u;
        }
    }
    // In the browser, reach the server on the same host that served the page
    // (port 9001), so remote players work without rebuilding.
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            let loc = win.location();
            if let Ok(host) = loc.hostname() {
                if !host.is_empty() {
                    let scheme = match loc.protocol().as_deref() {
                        Ok("https:") => "wss",
                        _ => "ws",
                    };
                    return format!("{scheme}://{host}:9001");
                }
            }
        }
    }
    "ws://127.0.0.1:9001".to_string()
}

fn setup(mut commands: Commands) {
    commands.spawn((
        Camera2d,
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::AutoMin {
                min_width: COLS as f32 * TILE_W + 120.0,
                min_height: ROWS as f32 * LAYER_H + 280.0,
            },
            ..OrthographicProjection::default_2d()
        }),
        Transform::from_xyz(0.0, (ROWS as f32 - 1.0) * LAYER_H / 2.0 + 10.0, 0.0),
    ));

    for row in 0..ROWS {
        for col in 0..COLS {
            let (x, y) = tile_center(col, row);
            commands.spawn((
                Sprite {
                    color: Color::srgb(0.45, 0.32, 0.22),
                    custom_size: Some(Vec2::new(TILE_W - 2.0, TILE_H)),
                    ..default()
                },
                Transform::from_xyz(x, y, 0.0),
                Visibility::Hidden,
                TileSprite(tile_index(col, row)),
            ));
        }
    }

    // Lava strip marking the kill plane.
    commands.spawn((
        Sprite {
            color: Color::srgb(0.85, 0.25, 0.05),
            custom_size: Some(Vec2::new(COLS as f32 * TILE_W + 400.0, 70.0)),
            ..default()
        },
        Transform::from_xyz(0.0, KILL_Y - 50.0, -1.0),
    ));

    commands.spawn((
        Text::new("Connecting to server..."),
        TextFont {
            font_size: 26.0,
            ..default()
        },
        TextColor(Color::WHITE),
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(12.0),
            left: Val::Px(16.0),
            ..default()
        },
        HudText,
    ));

    // Centered lobby / round-over overlay (roster + scoreboard).
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            Visibility::Hidden,
            LobbyPanel,
        ))
        .with_children(|c| {
            c.spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    min_width: Val::Px(340.0),
                    padding: UiRect::all(Val::Px(24.0)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.04, 0.05, 0.08, 0.82)),
            ))
            .with_children(|c| {
                c.spawn((
                    Text::new(""),
                    TextFont {
                        font_size: 22.0,
                        ..default()
                    },
                    TextColor(Color::WHITE),
                    LobbyText,
                ));
            });
        });
}

fn net_recv(net: NonSend<Net>, mut gv: ResMut<GameView>) {
    while let Some(ev) = net.receiver.try_recv() {
        match ev {
            WsEvent::Opened => gv.connected = true,
            WsEvent::Message(WsMessage::Text(t)) => {
                match serde_json::from_str::<ServerMsg>(&t) {
                    Ok(ServerMsg::Welcome { id }) => gv.my_id = Some(id),
                    Ok(ServerMsg::Snapshot(s)) => gv.snap = Some(s),
                    Err(e) => warn!("bad server message: {e}"),
                }
            }
            WsEvent::Message(_) => {}
            WsEvent::Error(e) => {
                warn!("websocket error: {e}");
                gv.connected = false;
            }
            WsEvent::Closed => gv.connected = false,
        }
    }
}

fn send_input(
    keys: Res<ButtonInput<KeyCode>>,
    mut net: NonSendMut<Net>,
    mut gv: ResMut<GameView>,
) {
    let inp = InputState {
        left: keys.any_pressed([KeyCode::ArrowLeft, KeyCode::KeyA]),
        right: keys.any_pressed([KeyCode::ArrowRight, KeyCode::KeyD]),
        jump: keys.any_pressed([KeyCode::Space, KeyCode::ArrowUp, KeyCode::KeyW]),
    };
    if inp != gv.last_input {
        let msg = serde_json::to_string(&ClientMsg::Input(inp.clone())).unwrap();
        net.sender.send(WsMessage::Text(msg));
        gv.last_input = inp;
    }
    if keys.just_pressed(KeyCode::KeyR) {
        // Toggle relative to the server's view of my ready state.
        let cur = gv.my_id.and_then(|id| {
            gv.snap
                .as_ref()
                .and_then(|s| s.players.iter().find(|p| p.id == id))
                .map(|p| p.ready)
        });
        let msg = serde_json::to_string(&ClientMsg::Ready(!cur.unwrap_or(false))).unwrap();
        net.sender.send(WsMessage::Text(msg));
    }
    if keys.just_pressed(KeyCode::Enter) {
        let msg = serde_json::to_string(&ClientMsg::Start).unwrap();
        net.sender.send(WsMessage::Text(msg));
    }
}

fn sync_tiles(
    gv: Res<GameView>,
    time: Res<Time>,
    mut q: Query<(&TileSprite, &mut Sprite, &mut Visibility)>,
) {
    let Some(snap) = &gv.snap else { return };
    for (ts, mut sprite, mut vis) in &mut q {
        let b = snap.tiles.get(ts.0).copied().unwrap_or(T_EMPTY);
        match decode_tile(b) {
            DecodedTile::Solid => {
                *vis = Visibility::Visible;
                sprite.color = Color::srgb(0.45, 0.32, 0.22);
            }
            DecodedTile::Armed { frac_remaining } => {
                *vis = Visibility::Visible;
                // Flash faster as the fuse runs out.
                let speed = 8.0 + (1.0 - frac_remaining) * 22.0;
                let t = (time.elapsed_secs() * speed).sin() * 0.5 + 0.5;
                sprite.color = Color::srgb(0.92, 0.12 + 0.55 * t, 0.08);
            }
            DecodedTile::Empty | DecodedTile::Gone => *vis = Visibility::Hidden,
        }
    }
}

fn player_color(id: u32, alpha: f32) -> Color {
    const PALETTE: [(f32, f32, f32); 8] = [
        (0.95, 0.55, 0.20),
        (0.30, 0.65, 0.95),
        (0.40, 0.85, 0.40),
        (0.95, 0.85, 0.25),
        (0.80, 0.40, 0.90),
        (0.30, 0.85, 0.80),
        (0.95, 0.40, 0.50),
        (0.70, 0.70, 0.75),
    ];
    let (r, g, b) = PALETTE[(id as usize) % PALETTE.len()];
    Color::srgba(r, g, b, alpha)
}

fn sync_players(
    mut commands: Commands,
    gv: Res<GameView>,
    time: Res<Time>,
    mut q: Query<(
        Entity,
        &PlayerSprite,
        &mut Transform,
        &mut Sprite,
        &mut Visibility,
    )>,
) {
    let Some(snap) = &gv.snap else { return };
    let in_lobby = matches!(snap.phase, Phase::Lobby);

    let mut seen = HashSet::new();
    for (entity, ps, mut tf, mut sprite, mut vis) in &mut q {
        let Some(p) = snap.players.iter().find(|p| p.id == ps.0) else {
            commands.entity(entity).despawn();
            continue;
        };
        seen.insert(p.id);
        *vis = if in_lobby {
            Visibility::Hidden
        } else {
            Visibility::Visible
        };
        let target = Vec3::new(p.x, p.y, 1.0);
        if tf.translation.distance(target) > 150.0 {
            tf.translation = target;
        } else {
            // Snapshots arrive at 30 Hz; smooth toward them for 60+ fps rendering.
            let k = 1.0 - (-18.0 * time.delta_secs()).exp();
            tf.translation = tf.translation.lerp(target, k);
        }
        sprite.color = player_color(ps.0, if p.alive { 1.0 } else { 0.25 });
    }

    for p in snap.players.iter().filter(|p| !seen.contains(&p.id)) {
        let mut e = commands.spawn((
            Sprite {
                color: player_color(p.id, 1.0),
                custom_size: Some(Vec2::new(PLAYER_HALF_W * 2.0, PLAYER_HALF_H * 2.0)),
                ..default()
            },
            Transform::from_xyz(p.x, p.y, 1.0),
            PlayerSprite(p.id),
        ));
        if gv.my_id == Some(p.id) {
            // White outline so you can spot yourself.
            e.with_children(|c| {
                c.spawn((
                    Sprite {
                        color: Color::WHITE,
                        custom_size: Some(Vec2::new(
                            PLAYER_HALF_W * 2.0 + 6.0,
                            PLAYER_HALF_H * 2.0 + 6.0,
                        )),
                        ..default()
                    },
                    Transform::from_xyz(0.0, 0.0, -0.1),
                ));
            });
        }
    }
}

fn update_hud(gv: Res<GameView>, mut q: Query<&mut Text, With<HudText>>) {
    let Ok(mut text) = q.single_mut() else { return };
    let s = if !gv.connected && gv.snap.is_none() {
        "Connecting to server...".to_string()
    } else if !gv.connected {
        "Disconnected from server.".to_string()
    } else {
        match &gv.snap {
            None => "Connected, waiting for server...".to_string(),
            Some(snap) => match &snap.phase {
                // Lobby and RoundOver are shown in the centered overlay panel.
                Phase::Lobby | Phase::RoundOver { .. } => String::new(),
                Phase::Countdown { secs } => format!("Get ready... {}", secs.ceil() as i32),
                Phase::Playing => {
                    let alive = snap.players.iter().filter(|p| p.alive).count();
                    let me_dead = gv
                        .my_id
                        .map(|id| snap.players.iter().any(|p| p.id == id && !p.alive))
                        .unwrap_or(false);
                    if me_dead {
                        format!("{alive} alive — you're out! Spectating...")
                    } else {
                        format!("{alive} alive — keep moving!")
                    }
                }
            },
        }
    };
    if text.0 != s {
        text.0 = s;
    }
}

/// Build and show the centered lobby/round-over overlay (roster + scoreboard).
fn update_lobby_panel(
    gv: Res<GameView>,
    mut q_vis: Query<&mut Visibility, With<LobbyPanel>>,
    mut q_text: Query<&mut Text, With<LobbyText>>,
) {
    let Ok(mut vis) = q_vis.single_mut() else {
        return;
    };
    let show = matches!(
        gv.snap.as_ref().map(|s| &s.phase),
        Some(Phase::Lobby | Phase::RoundOver { .. })
    );
    *vis = if show { Visibility::Visible } else { Visibility::Hidden };
    if !show {
        return;
    }
    let (Some(snap), Ok(mut text)) = (gv.snap.as_ref(), q_text.single_mut()) else {
        return;
    };

    let me = gv.my_id;
    let label = |p: &PlayerInfo| {
        let you = if Some(p.id) == me { " (you)" } else { "" };
        (p.id, you)
    };

    let s = match &snap.phase {
        Phase::Lobby => {
            let mut players: Vec<&PlayerInfo> = snap.players.iter().collect();
            players.sort_by_key(|p| p.id);
            let mut out = format!("TNT RUN — LOBBY\n\nPlayers ({})\n", players.len());
            for p in &players {
                let (id, you) = label(p);
                let state = if p.ready { "READY" } else { "…not ready" };
                out.push_str(&format!("  Player {id}{you}   {state}   ({} wins)\n", p.wins));
            }
            out.push_str(if players.len() < 2 {
                "\nWaiting for another player…   [Enter] start solo"
            } else {
                "\n[R] ready up    [Enter] force start"
            });
            out
        }
        Phase::RoundOver { winner, .. } => {
            let headline = match winner {
                Some(w) if Some(*w) == me => "ROUND OVER — You win!".to_string(),
                Some(w) => format!("ROUND OVER — Player {w} wins!"),
                None => "ROUND OVER — Nobody survived!".to_string(),
            };
            let mut players: Vec<&PlayerInfo> = snap.players.iter().collect();
            players.sort_by(|a, b| b.wins.cmp(&a.wins).then(a.id.cmp(&b.id)));
            let mut out = format!("{headline}\n\nScoreboard\n");
            for p in &players {
                let (id, you) = label(p);
                out.push_str(&format!("  Player {id}{you}   {} wins\n", p.wins));
            }
            out
        }
        _ => String::new(),
    };
    if text.0 != s {
        text.0 = s;
    }
}
