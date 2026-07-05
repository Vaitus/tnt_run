//! End-to-end smoke test: connects two clients to a running server and checks
//! that a round plays out (countdown, tiles arming, explosions, a winner).
//! Run the server first, then: cargo run -p server --example smoke

use futures_util::{SinkExt, StreamExt};
use shared::*;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

async fn next_msg(ws: &mut Ws) -> ServerMsg {
    loop {
        let m = ws.next().await.expect("connection closed").expect("ws error");
        if let Message::Text(t) = m {
            return serde_json::from_str(t.as_str()).expect("unparseable server msg");
        }
    }
}

#[tokio::main]
async fn main() {
    let url = "ws://127.0.0.1:9001";
    let (mut a, _) = connect_async(url).await.expect("connect a");
    let (mut b, _) = connect_async(url).await.expect("connect b");

    let ServerMsg::Welcome { id: ida } = next_msg(&mut a).await else {
        panic!("expected Welcome for a");
    };
    let ServerMsg::Welcome { id: idb } = next_msg(&mut b).await else {
        panic!("expected Welcome for b");
    };
    println!("joined as players {ida} and {idb}");

    // Both ready up so the server starts the round (no more auto-start on connect).
    let ready = serde_json::to_string(&ClientMsg::Ready(true)).unwrap();
    a.send(Message::Text(ready.clone().into())).await.unwrap();
    b.send(Message::Text(ready.into())).await.unwrap();

    // Player A holds right so it runs across tiles; B stands still and lets
    // the tile under it explode.
    let inp = serde_json::to_string(&ClientMsg::Input(InputState {
        left: false,
        right: true,
        jump: false,
    }))
    .unwrap();
    a.send(Message::Text(inp.into())).await.unwrap();

    let (mut saw_countdown, mut saw_playing, mut saw_armed, mut saw_gone) =
        (false, false, false, false);
    let mut remaining = 1500; // ~50s of snapshots at 30 Hz
    loop {
        let ServerMsg::Snapshot(s) = next_msg(&mut b).await else {
            continue;
        };
        match &s.phase {
            Phase::Countdown { .. } => saw_countdown = true,
            Phase::Playing => {
                saw_playing = true;
                saw_armed |= s.tiles.iter().any(|&t| t >= 10);
                saw_gone |= s.tiles.iter().any(|&t| t == T_GONE);
            }
            Phase::RoundOver { winner, .. } => {
                // The round can end in the same tick as the fatal explosion,
                // so count tiles in this snapshot too.
                saw_gone |= s.tiles.iter().any(|&t| t == T_GONE);
                println!("round over, winner: {winner:?}");
                break;
            }
            Phase::Lobby => {}
        }
        remaining -= 1;
        assert!(remaining > 0, "timed out waiting for the round to end");
    }
    assert!(
        saw_countdown && saw_playing && saw_armed && saw_gone,
        "countdown={saw_countdown} playing={saw_playing} armed={saw_armed} gone={saw_gone}"
    );
    println!("smoke test passed");
}
