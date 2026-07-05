# TNT Run

A small 2D multiplayer elimination game. Side-view arena with four layers of
tile platforms. Any tile you stand on arms into TNT and explodes ~1.2s later —
if you're still in the blast you're out, and the tile is gone for the rest of
the round. Fall into the lava at the bottom and you're out too. Last player
standing wins; rounds restart automatically.

**Controls:** A/D or ←/→ to move, Space/W/↑ to jump (variable height — tap for a
short hop, hold for the full arc, with a little coyote time and jump buffering),
R to toggle ready in the lobby, Enter to force-start. A round begins once 2+
players are all readied up (or someone hits Enter); ready state persists, so a
full lobby loops straight into the next round.

## Architecture

- `shared/` — protocol messages, game constants, and the platformer physics step.
- `server/` — authoritative game server (tokio + websockets). Simulates at 30 Hz,
  clients only send inputs, server broadcasts full snapshots.
- `client/` — Bevy renderer/input client. Runs native and in the browser (wasm).

## Running locally (native)

```sh
cargo run -p server          # terminal 1
cargo run -p client          # terminal 2 (one window per player)
cargo run -p client          # terminal 3
```

The client connects to `ws://127.0.0.1:9001` by default. Override with the
`TNT_SERVER` env var or a CLI arg: `cargo run -p client -- ws://host:9001`.
The server bind address is configurable via `TNT_ADDR` (default `0.0.0.0:9001`).

## Running in the browser (wasm)

One-time setup:

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk
```

Then:

```sh
cargo run -p server          # terminal 1
cd client && trunk serve     # terminal 2
```

Open http://localhost:8080 in two browser tabs/machines. The wasm build connects
to the server on the same host that served the page (port 9001, `wss` when the
page is loaded over https), so remote players can just open the Trunk URL on the
host machine — no rebuild needed. It falls back to `ws://127.0.0.1:9001` when the
host can't be determined.
