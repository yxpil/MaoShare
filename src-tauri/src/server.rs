//! 局域网投屏信令服务：本地 HTTP(WebSocket) + 局域网 HTTPS(发送页 / WebSocket / 二维码) + DLNA。

use crate::upnp::{self, UpnpState};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use axum_server::tls_rustls::RustlsConfig;
use qrcode::render::svg;
use qrcode::QrCode;
use rcgen::{CertificateParams, KeyPair};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

const SENDER_HTML: &str = include_str!("../../sender/index.html");
const SENDER_CSS: &str = include_str!("../../sender/styles.css");
const SENDER_JS: &str = include_str!("../../sender/app.js");

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServerConfig {
    pub local_port: u16,
    pub lan_port: u16,
    pub addresses: Vec<String>,
}

#[derive(Clone)]
struct Client {
    role: String,
    name: String,
    tx: mpsc::UnboundedSender<String>,
}

#[derive(Clone, Default)]
pub struct ServerState {
    clients: Arc<Mutex<HashMap<String, Client>>>,
    active_sender: Arc<Mutex<Option<String>>>,
    lan_url: Arc<Mutex<Option<String>>>,
    device_name: Arc<Mutex<String>>,
}

impl ServerState {
    fn send_to(&self, id: &str, msg: Value) {
        if let Some(client) = self.clients.lock().unwrap().get(id) {
            let _ = client.tx.send(msg.to_string());
        }
    }

    fn broadcast(&self, role_filter: Option<&str>, msg: Value) {
        let clients = self.clients.lock().unwrap();
        for client in clients.values() {
            if role_filter.map(|r| r == client.role).unwrap_or(true) {
                let _ = client.tx.send(msg.to_string());
            }
        }
    }

    fn first_receiver(&self) -> Option<String> {
        self.clients
            .lock()
            .unwrap()
            .iter()
            .find(|(_, c)| c.role == "receiver")
            .map(|(id, _)| id.clone())
    }

    fn notify_devices(&self) {
        let clients = self.clients.lock().unwrap();
        let senders: Vec<Value> = clients
            .iter()
            .filter(|(_, c)| c.role == "sender")
            .map(|(id, c)| json!({ "id": id, "name": c.name }))
            .collect();
        let active = self.active_sender.lock().unwrap().clone();
        let receiver_id = clients
            .iter()
            .find(|(_, c)| c.role == "receiver")
            .map(|(id, _)| id.clone());
        let receiver_count = clients.values().filter(|c| c.role == "receiver").count();
        let msg = json!({
            "type": "devices",
            "senders": senders,
            "activeSender": active,
            "receiverId": receiver_id,
            "receiverCount": receiver_count
        });
        drop(clients);
        self.broadcast(None, msg);
    }
}

#[derive(Deserialize)]
struct WsQuery {
    role: Option<String>,
    name: Option<String>,
}

pub struct RunningServer {
    local_handle: axum_server::Handle<SocketAddr>,
    lan_handle: axum_server::Handle<SocketAddr>,
    upnp_handle: axum_server::Handle<SocketAddr>,
    desktop_signal_handle: axum_server::Handle<SocketAddr>,
    ssdp_abort: Option<tokio::task::AbortHandle>,
    discovery_abort: Option<tokio::task::AbortHandle>,
    state: ServerState,
}

impl RunningServer {
    pub fn shutdown(&self) {
        self.local_handle.shutdown();
        self.lan_handle.shutdown();
        self.upnp_handle.shutdown();
        self.desktop_signal_handle.shutdown();
        if let Some(abort) = &self.ssdp_abort { abort.abort(); }
        if let Some(abort) = &self.discovery_abort { abort.abort(); }
    }

    pub fn set_lan_url(&self, url: String) {
        *self.state.lan_url.lock().unwrap() = Some(url);
    }

    pub fn set_device_name(&self, name: String) {
        *self.state.device_name.lock().unwrap() = name;
    }
}

pub async fn start(config: ServerConfig, upnp_state: UpnpState, device_name: Arc<Mutex<String>>) -> Result<RunningServer, String> {
    let mut state = ServerState::default();
    state.device_name = device_name;
    let selected_ip = config
        .addresses
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    *state.lan_url.lock().unwrap() =
        Some(format!("https://{}:{}", selected_ip, config.lan_port));

    let app = Router::new()
        .route("/", get(sender_page))
        .route("/styles.css", get(sender_css))
        .route("/app.js", get(sender_js))
        .route("/qr.svg", get(qr_code))
        .route("/health", get(|| async { "ok" }))
        .route("/signal", get(ws_handler))
        .with_state(state.clone());

    // 1) 本机明文 HTTP / WebSocket：供 Tauri 窗口内的接收端使用
    let local_addr: SocketAddr = (Ipv4Addr::LOCALHOST, config.local_port).into();
    let local_handle: axum_server::Handle<SocketAddr> = axum_server::Handle::new();
    let local_app = app.clone();
    let local_spawn_handle = local_handle.clone();
    tokio::spawn(async move {
        if let Err(e) = axum_server::bind(local_addr)
            .handle(local_spawn_handle)
            .serve(local_app.into_make_service())
            .await
        {
            eprintln!("[maoshare] 本地服务异常: {e}");
        }
    });

    // 2) 局域网 HTTPS：发送页必须运行在安全上下文中才能调用屏幕/摄像头 API
    let lan_addr: SocketAddr = (Ipv4Addr::UNSPECIFIED, config.lan_port).into();
    let tls = make_tls_config(&config.addresses).await?;
    let lan_handle: axum_server::Handle<SocketAddr> = axum_server::Handle::new();
    let lan_spawn_handle = lan_handle.clone();
    tokio::spawn(async move {
        if let Err(e) = axum_server::bind_rustls(lan_addr, tls)
            .handle(lan_spawn_handle)
            .serve(app.into_make_service())
            .await
        {
            eprintln!("[maoshare] 局域网服务异常: {e}");
        }
    });

    // 3) DLNA / UPnP MediaRenderer：普通视频 App 的投屏入口
    let dlna_port = config.lan_port + 1;
    let upnp_router = upnp::router(upnp::UpnpRouterState {
        upnp: upnp_state.clone(),
        ip: selected_ip.clone(),
        port: dlna_port,
    });
    let upnp_handle: axum_server::Handle<SocketAddr> = axum_server::Handle::new();
    let upnp_spawn_handle = upnp_handle.clone();
    let upnp_addr: SocketAddr = (Ipv4Addr::UNSPECIFIED, dlna_port).into();
    tokio::spawn(async move {
        if let Err(e) = axum_server::bind(upnp_addr)
            .handle(upnp_spawn_handle)
            .serve(upnp_router.into_make_service())
            .await
        {
            eprintln!("[maoshare] DLNA 服务异常: {e}");
        }
    });
    // 4) 桌面发送端明文信令：避免 Tauri WebView 不信任目标电脑的自签名 WSS 证书
    let desktop_signal_port = config.lan_port + 2;
    let desktop_signal_addr: SocketAddr = (Ipv4Addr::UNSPECIFIED, desktop_signal_port).into();
    let desktop_signal_handle: axum_server::Handle<SocketAddr> = axum_server::Handle::new();
    let desktop_spawn_handle = desktop_signal_handle.clone();
    let desktop_signal_app = Router::new()
        .route("/signal", get(desktop_ws_handler))
        .with_state(state.clone());
    tokio::spawn(async move {
        if let Err(e) = axum_server::bind(desktop_signal_addr)
            .handle(desktop_spawn_handle)
            .serve(desktop_signal_app.into_make_service_with_connect_info::<SocketAddr>())
            .await
        {
            eprintln!("[maoshare] 桌面发送信令异常: {e}");
        }
    });
    let ssdp_abort = match upnp::start_ssdp(upnp_state, selected_ip.clone(), dlna_port).await {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("[maoshare] SSDP 启动失败: {e}");
            None
        }
    };

    let discovery_abort = match crate::discover::start(state.device_name.clone(), selected_ip).await {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("[maoshare] 设备发现启动失败: {e}");
            None
        }
    };

    Ok(RunningServer {
        local_handle,
        lan_handle,
        upnp_handle,
        desktop_signal_handle,
        ssdp_abort,
        discovery_abort,
        state: state.clone(),
    })
}

async fn make_tls_config(addresses: &[String]) -> Result<RustlsConfig, String> {
    let mut names = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "maoshare.local".to_string(),
    ];
    names.extend_from_slice(addresses);
    names.sort();
    names.dedup();

    let params = CertificateParams::new(names).map_err(|e| format!("证书参数失败: {e}"))?;
    let key = KeyPair::generate().map_err(|e| format!("密钥生成失败: {e}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("证书签名失败: {e}"))?;

    RustlsConfig::from_der(vec![cert.der().as_ref().to_vec()], key.serialize_der())
        .await
        .map_err(|e| format!("TLS 配置失败: {e}"))
}

async fn desktop_ws_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(query): Query<WsQuery>,
    State(state): State<ServerState>,
) -> Response {
    ws.on_upgrade(move |mut socket| async move {
        if query.role.as_deref().unwrap_or("sender") == "sender"
            && crate::discover::is_local_ip(&peer.ip().to_string())
        {
            let message = json!({"type": "reject", "reason": "不能投屏到当前电脑，请选择另一台设备"});
            let _ = socket.send(Message::Text(message.to_string().into())).await;
            return;
        }
        socket_loop(socket, state, query).await;
    })
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
    State(state): State<ServerState>,
) -> Response {
    ws.on_upgrade(move |socket| socket_loop(socket, state, query))
}

async fn socket_loop(mut socket: WebSocket, state: ServerState, query: WsQuery) {
    let id = Uuid::new_v4().to_string();
    let role = query.role.unwrap_or_else(|| "sender".to_string());
    let name = query.name.unwrap_or_else(|| "未命名设备".to_string());
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    state.clients.lock().unwrap().insert(
        id.clone(),
        Client {
            role: role.clone(),
            name: name.clone(),
            tx: tx.clone(),
        },
    );
    let _ = tx.send(
        json!({ "type": "welcome", "id": id, "role": role, "name": name }).to_string(),
    );
    state.notify_devices();

    loop {
        tokio::select! {
            Some(outgoing) = rx.recv() => {
                if socket.send(Message::Text(outgoing.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => handle_message(&state, &id, &text),
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }

    let was_sender = state.active_sender.lock().unwrap().clone() == Some(id.clone());
    state.clients.lock().unwrap().remove(&id);
    if was_sender {
        *state.active_sender.lock().unwrap() = None;
        state.broadcast(
            Some("receiver"),
            json!({ "type": "stream_stopped", "from": id }),
        );
        state.broadcast(Some("sender"), json!({ "type": "bye", "from": id }));
    }
    state.notify_devices();
}

fn handle_message(state: &ServerState, from: &str, text: &str) {
    let mut msg: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return,
    };
    let kind = msg["type"].as_str().unwrap_or("").to_string();
    let to = msg["to"].as_str().map(str::to_string);
    msg["from"] = json!(from);

    match kind.as_str() {
        "offer" => {
            let target = to.or_else(|| state.first_receiver());
            if let Some(target) = target {
                *state.active_sender.lock().unwrap() = Some(from.to_string());
                state.send_to(&target, msg.clone());
                state.broadcast(
                    Some("receiver"),
                    json!({ "type": "stream_started", "from": from }),
                );
                state.notify_devices();
            }
        }
        "answer" | "ice" | "reject" | "stop" => {
            if let Some(target) = to {
                state.send_to(&target, msg);
            }
        }
        _ => {}
    }
}

async fn sender_page() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], SENDER_HTML)
}

async fn sender_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], SENDER_CSS)
}

async fn sender_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        SENDER_JS,
    )
}

pub fn qr_svg(url: &str) -> Result<String, String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#171717"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

async fn qr_code(State(state): State<ServerState>) -> impl IntoResponse {
    let url = state
        .lan_url
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| "https://127.0.0.1:17891".to_string());
    let svg = match qr_svg(&url) {
        Ok(s) => s,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "QR error").into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        svg,
    )
        .into_response()
}
