use axum::{
    extract::{DefaultBodyLimit, Path, State},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex}, // Arc is used for shared message storage and pointers
};
use tokio::net::TcpListener;

// Generic MPC message envelope
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MpcMessage {
    id: String,
    sender: u16,
    receiver: Option<u16>, // None means broadcast
    body: String,          // JSON-serialized inner protocol message
}

#[derive(Default)]
struct Session {
    // P2P messages: receiver ID -> queue
    private_msgs: HashMap<u16, Vec<Arc<MpcMessage>>>,
    // Broadcast messages: global ordered log
    broadcast_msgs: Vec<Arc<MpcMessage>>,
    // Broadcast cursor: last consumed broadcast index per party
    broadcast_cursors: HashMap<u16, usize>,
    
    seen: HashSet<String>,
}

// In-memory store:
// Session ID -> Session data
type MessageStore = Arc<Mutex<HashMap<String, Session>>>;

#[tokio::main]
async fn main() {
    let store = MessageStore::default();
    
    // Route definitions
    let app = Router::new()
        .route("/:session_id/msg", post(send_msg))           // send endpoint (with session ID)
        .route("/:session_id/msg/:party_id", get(recv_msgs)) // receive endpoint (with session ID)
        .with_state(store)
        .layer(DefaultBodyLimit::max(100 * 1024 * 1024)); // raise to 100MB for large Aux ZKP payloads

    println!("Relay server listening on 0.0.0.0:3000");
    let listener = TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

// Handler: send message
async fn send_msg(
    State(store): State<MessageStore>,
    Path(session_id): Path<String>,
    Json(msg): Json<MpcMessage>,
) -> Json<&'static str> {
    let mut db = store.lock().unwrap();
    let session = db.entry(session_id).or_default();
    
    // Deduplication check
    if session.seen.contains(&msg.id) {
        return Json("OK");
    }
    session.seen.insert(msg.id.clone());

    let msg_arc = Arc::new(msg); // Wrap into Arc for shared ownership
    
    if let Some(recv_id) = msg_arc.receiver {
        // P2P: store only for the target receiver
        session.private_msgs.entry(recv_id).or_default().push(msg_arc);
    } else {
        // Broadcast: append to global log for all parties
        session.broadcast_msgs.push(msg_arc);
    }
    Json("OK")
}

// Handler: receive messages (P2P is consume-on-read)
async fn recv_msgs(
    State(store): State<MessageStore>,
    Path((session_id, party_id)): Path<(String, u16)>,
) -> Json<Vec<Arc<MpcMessage>>> {
    let mut db = store.lock().unwrap();
    if let Some(session) = db.get_mut(&session_id) {
        // 1) Drain private messages (consume-on-read)
        let mut result = session.private_msgs.remove(&party_id).unwrap_or_default();

        // 2) Fetch unread broadcast messages using cursor
        let cursor = session.broadcast_cursors.entry(party_id).or_insert(0);
        if *cursor < session.broadcast_msgs.len() {
            let new_broadcasts = &session.broadcast_msgs[*cursor..];
            result.extend_from_slice(new_broadcasts);
            *cursor = session.broadcast_msgs.len(); // Advance cursor
        }

        Json(result)
    } else {
        Json(vec![])
    }
}