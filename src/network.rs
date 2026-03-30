use futures::{Sink, SinkExt, Stream, StreamExt};
use rand::Rng;
use reqwest::Client;
use round_based::{Incoming, MessageDestination, MessageType, Outgoing};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::PollSender;



// cggmp24 does not implement transport by itself; it relies on round-based
// abstractions:
// - Sink (outgoing): once a protocol round is computed, outgoing messages are
//   pushed into Sink.
// - Stream (incoming): the protocol waits for the next-round inputs from Stream.
//
// Adapter design:
// - `make_http_channel` creates two in-memory channels with `tokio::sync::mpsc`,
//   then wraps them as Stream/Sink.
// - Two background `tokio::spawn` tasks are started:
//   1) read from Sink and POST messages to the relay server;
//   2) poll the server and push received messages into Stream.
//
// Broadcast and P2P mapping:
// - P2P: `receiver = Some(party_id)`; server stores message only for target queue.
// - Broadcast: `receiver = None`; server fans out to all parties except sender.

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MpcMessage {
    id: String,
    sender: u16,
    receiver: Option<u16>,
    body: String,
}

// Factory function: create an HTTP transport channel pair
pub fn make_http_channel<M>(
    client: &Client,      // [Change] Reuse shared Client
    server_url: &str,     // [Change] Use &str to reduce clones
    session_id: &str,     // [Change] Use &str
    my_id: u16,
) -> (
    impl Stream<Item = Result<Incoming<M>, std::io::Error>> + Unpin, // Incoming channel
    impl Sink<Outgoing<M>, Error = std::io::Error> + Unpin, // Outgoing channel
)
where
    M: serde::de::DeserializeOwned + serde::Serialize + Send + 'static,
{
    // ================== Outgoing side (Sink) ==================
    // Create an mpsc channel and wrap the sender side as Sink.
    // A background task reads from receiver side and POSTs messages.
    let (tx_out, mut rx_out) = mpsc::channel::<Outgoing<M>>(10000); // [Fix] Increase buffer to 10000 to avoid deadlocks
    
    let server_url_sender = server_url.to_string();
    let client_sender = client.clone();
    let session_id_sender = session_id.to_string();
    
    tokio::spawn(async move {
        while let Some(msg) = rx_out.recv().await {
            let body = serde_json::to_string(&msg.msg).unwrap();
            let receiver = match msg.recipient {
                MessageDestination::AllParties => None,
                MessageDestination::OneParty(id) => Some(id),
            };

            let id = format!("{:x}", rand::thread_rng().gen::<u128>());
            let payload = MpcMessage {
                id,
                sender: my_id,
                receiver,
                body,
            };

            // Retry is required for MPC reliability.
            // If sending fails (network jitter/server overload), the protocol may deadlock.
            loop {
                let req = client_sender
                    .post(format!("{}/{}/msg", server_url_sender, session_id_sender))
                    .json(&payload);

                match req.send().await {
                    Ok(resp) => {
                        if resp.status().is_success() {
                            break; // Sent successfully; exit retry loop
                        }
                        eprintln!("[Net] Send error: Server status {}, retrying...", resp.status());
                    }
                    Err(e) => eprintln!("[Net] Send error: {}, retrying...", e),
                }
                // Wait 500ms before retry
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    });

    // Convert tx_out into Sink
    let sink = PollSender::new(tx_out).sink_map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "mpsc send failed"));

    // ================== Incoming side (Stream) ==================
    // A background task polls the server and pushes messages into mpsc.
    let (tx_in, rx_in) = mpsc::channel::<Result<Incoming<M>, std::io::Error>>(10000); // [Fix] Increase buffer to 10000
    
    let server_url_receiver = server_url.to_string();
    let client_receiver = client.clone();
    let session_id_receiver = session_id.to_string();

    tokio::spawn(async move {
        let mut msg_id_counter = 0u64;
        loop {
            if tx_in.is_closed() {
                break;
            }

            let url = format!("{}/{}/msg/{}", server_url_receiver, session_id_receiver, my_id);
            let mut received_count = 0;
            match client_receiver.get(&url).send().await {
                Ok(resp) => {
                    match resp.json::<Vec<MpcMessage>>().await {
                        Ok(msgs) => {
                            received_count = msgs.len();
                            if !msgs.is_empty() {
                                println!("[Net] Party {} received {} messages", my_id, msgs.len());
                            }
                            for raw_msg in msgs {
                                // Deserialize inner message payload
                                match serde_json::from_str::<M>(&raw_msg.body) {
                                    Ok(parsed_body) => {
                                        let msg_type = if raw_msg.receiver.is_some() {
                                            MessageType::P2P
                                        } else {
                                            MessageType::Broadcast
                                        };
                                        msg_id_counter += 1;
                                        let incoming = Incoming {
                                            id: msg_id_counter,
                                            sender: raw_msg.sender,
                                            msg_type,
                                            msg: parsed_body,
                                        };
                                        if tx_in.send(Ok(incoming)).await.is_err() {
                                            return; // Channel closed
                                        }
                                    }
                                    Err(e) => eprintln!("Deserialize error: {}", e),
                                }
                            }
                        }
                        Err(e) => {
                            // Handle JSON decoding errors (e.g., server returned HTML on 413)
                            eprintln!("[Net] Party {} failed to decode response: {}", my_id, e);
                        }
                    }
                }
                Err(e) => eprintln!("Poll error: {}", e),
            }
            // Polling backoff strategy:
            // sleep 1ms even when messages are received to avoid starvation and busy loops.
            if received_count > 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });

    // Convert rx_in into Stream
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx_in)
        .map(|res| res.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)));

    (stream, sink)
}