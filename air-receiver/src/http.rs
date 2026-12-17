//! Optional HTTP control plane on a separate port from raw EDI/TCP.
//!
//! `GET /edi` upgrades to a WebSocket carrying the same EDI frames as EDI/TCP,
//! one complete frame per binary message, so browsers need no frame forwarder.

use std::future::IntoFuture;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::thread::{self, JoinHandle};

use axum::{
    body::Bytes,
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        FromRef, State,
    },
    http::StatusCode,
    response::Response,
    routing::{get, post, put},
    Json, Router,
};
use edinburgh_air_receiver::dab::constants::channel_frequency;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot};
use tower_http::cors::CorsLayer;
use tracing::{debug, info};

use crate::control::{Command, Control, Status, SubmitError};
use crate::output::Frame;

#[derive(Clone)]
struct AppState {
    control: Control,
    frames: broadcast::Sender<Frame>,
}

impl FromRef<AppState> for Control {
    fn from_ref(state: &AppState) -> Self {
        state.control.clone()
    }
}

impl FromRef<AppState> for broadcast::Sender<Frame> {
    fn from_ref(state: &AppState) -> Self {
        state.frames.clone()
    }
}

type ApiError = (StatusCode, Json<Message>);

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelRequest {
    channel: String,
}

pub struct HttpServer {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HttpServer {
    pub fn bind(
        address: SocketAddr,
        control: Control,
        frames: broadcast::Sender<Frame>,
    ) -> io::Result<Self> {
        // Bind before spawning so address conflicts fail startup synchronously.
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (shutdown, stopped) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("http-control".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let result = async {
                        let listener = tokio::net::TcpListener::from_std(listener)?;
                        tokio::select! {
                            result = axum::serve(listener, router(control, frames)).into_future() => result,
                            _ = stopped => Ok(()),
                        }
                    }
                    .await;
                    if let Err(error) = result {
                        tracing::error!(%error, "HTTP control server failed");
                    }
                });
            })?;
        info!(%address, "HTTP control listening");
        Ok(Self {
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn router(control: Control, frames: broadcast::Sender<Frame>) -> Router {
    Router::new()
        .route("/status", get(status))
        .route("/channel", put(channel))
        .route("/scan", post(scan))
        .route("/edi", get(edi))
        // The web UI is usually served from another origin; this is a LAN
        // control API without authentication anyway.
        .layer(CorsLayer::permissive())
        .with_state(AppState { control, frames })
}

async fn edi(ws: WebSocketUpgrade, State(frames): State<broadcast::Sender<Frame>>) -> Response {
    let frames = frames.subscribe();
    ws.on_upgrade(move |socket| stream_frames(socket, frames))
}

async fn stream_frames(mut socket: WebSocket, mut frames: broadcast::Receiver<Frame>) {
    info!("EDI WebSocket client connected");
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Ok(frame) => {
                    let message = WsMessage::Binary(Bytes::copy_from_slice(&frame));
                    if socket.send(message).await.is_err() {
                        break;
                    }
                }
                // Every message is a complete frame: a slow client just skips some.
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    debug!(skipped, "EDI WebSocket client lagging; frames skipped");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            message = socket.recv() => match message {
                None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    info!("EDI WebSocket client disconnected");
}

async fn status(State(control): State<Control>) -> Json<Status> {
    Json(control.status())
}

async fn channel(
    State(control): State<Control>,
    Json(request): Json<ChannelRequest>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    let channel = request.channel.trim().to_ascii_uppercase();
    if channel_frequency(&channel).is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(Message {
                message: "unknown DAB Band III channel",
            }),
        ));
    }
    accept(&control, Command::Channel(channel))
}

async fn scan(State(control): State<Control>) -> Result<(StatusCode, Json<Message>), ApiError> {
    accept(&control, Command::Scan)
}

fn accept(control: &Control, command: Command) -> Result<(StatusCode, Json<Message>), ApiError> {
    control.submit(command).map_err(|error| match error {
        SubmitError::Busy => (
            StatusCode::CONFLICT,
            Json(Message {
                message: "receiver is busy",
            }),
        ),
        SubmitError::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Message {
                message: "receiver is unavailable",
            }),
        ),
    })?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Message {
            message: "accepted",
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;

    #[test]
    fn validates_channels_and_serializes_scan_control() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (control, commands) = Control::new("12C");
            control.receiving("12C");
            let app = router(control.clone(), broadcast::channel(1).0);
            for (channel, expected) in [
                ("42Z", StatusCode::BAD_REQUEST),
                ("9d", StatusCode::ACCEPTED),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::put("/channel")
                            .header("content-type", "application/json")
                            .body(Body::from(format!(r#"{{"channel":"{channel}"}}"#)))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), expected);
            }
            assert_eq!(commands.try_recv().unwrap(), Command::Channel("9D".into()));
            let response = app
                .clone()
                .oneshot(Request::post("/scan").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            control.receiving("9D");
            let response = app
                .clone()
                .oneshot(Request::post("/scan").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            assert_eq!(commands.try_recv().unwrap(), Command::Scan);
            for (block, completed) in [("5A", 0), ("12C", 30)] {
                control.scan_progress(block, completed, None);
                let response = app
                    .clone()
                    .oneshot(Request::get("/status").body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let body = to_bytes(response.into_body(), 65536).await.unwrap();
                let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(json["state"], "scanning");
                assert_eq!(json["channel"], block);
                assert_eq!(json["selected_channel"], "9D");
                assert_eq!(json["scan"]["state"], "running");
                assert_eq!(json["scan"]["completed_blocks"], completed);
                assert_eq!(json["scan"]["current_channel"], block);
            }
            control.scan_progress("13F", 38, None);
            control.scan_finished(None);
            assert_eq!(control.status().state, crate::control::Phase::Switching);
            control.receiving("9D");
            let response = app
                .clone()
                .oneshot(Request::get("/status").body(Body::empty()).unwrap())
                .await
                .unwrap();
            let body = to_bytes(response.into_body(), 65536).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["state"], "receiving");
            assert_eq!(json["channel"], "9D");
            assert_eq!(json["frequency_hz"], 208_064_000);
            assert_eq!(json["scan"]["state"], "complete");
            assert_eq!(json["scan"]["completed_blocks"], 38);
            assert!(json["scan"]["current_channel"].is_null());
            assert!(json["scan"]["ensembles"].is_array());
            let response = app
                .oneshot(Request::get("/ensembles").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        });
    }

    #[test]
    fn streams_published_frames_over_websocket() {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (control, _commands) = Control::new("12C");
            let (frames, _) = broadcast::channel(4);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(axum::serve(listener, router(control, frames.clone())).into_future());

            let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}/edi"))
                .await
                .unwrap();
            // The subscription is made during the upgrade, before the client sees 101.
            assert_eq!(frames.receiver_count(), 1);
            frames.send(Frame::new(b"first".to_vec())).unwrap();
            frames.send(Frame::new(b"second".to_vec())).unwrap();
            for expected in [&b"first"[..], b"second"] {
                match client.next().await.unwrap().unwrap() {
                    Message::Binary(data) => assert_eq!(&data[..], expected),
                    other => panic!("unexpected message: {other:?}"),
                }
            }
        });
    }
}
