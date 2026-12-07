//! DLNA / UPnP MediaRenderer：让 Bilibili、爱奇艺等 App 的「投屏」按钮能发现本机。

use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Response, StatusCode};
use axum::routing::{any, get, post};
use axum::Router;
use futures::StreamExt;
use tokio::process::Command;
use tokio_util::io::ReaderStream;
use serde::{Deserialize, Serialize};
use serde_json::json;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use uuid::Uuid;

const DEVICE_TYPE: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
const AVTRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
const RENDERING: &str = "urn:schemas-upnp-org:service:RenderingControl:1";
const CONNECTION: &str = "urn:schemas-upnp-org:service:ConnectionManager:1";
const SSDP_ADDR: &str = "239.255.255.250:1900";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlnaCommand {
    pub seq: u64,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<u8>,
}

#[derive(Clone)]
pub struct UpnpState {
    uri: Arc<Mutex<String>>,
    metadata: Arc<Mutex<String>>,
    transport: Arc<Mutex<String>>,
    volume: Arc<Mutex<u8>>,
    duration: Arc<Mutex<f64>>,
    position: Arc<Mutex<f64>>,
    command: Arc<Mutex<DlnaCommand>>,
    last_uri: Arc<Mutex<String>>,
    media_error: Arc<Mutex<String>>,
    subscriptions: Arc<Mutex<Vec<(String, String)>>>,
    pub device_uuid: String,
}

impl Default for UpnpState {
    fn default() -> Self {
        Self::new()
    }
}

impl UpnpState {
    pub fn new() -> Self {
        Self {
            uri: Arc::new(Mutex::new(String::new())),
            metadata: Arc::new(Mutex::new(String::new())),
            transport: Arc::new(Mutex::new("STOPPED".to_string())),
            volume: Arc::new(Mutex::new(60)),
            duration: Arc::new(Mutex::new(0.0)),
            position: Arc::new(Mutex::new(0.0)),
            command: Arc::new(Mutex::new(DlnaCommand {
                seq: 0,
                action: "none".to_string(),
                url: None,
                title: None,
                seconds: None,
                volume: None,
            })),
            last_uri: Arc::new(Mutex::new(String::new())),
            media_error: Arc::new(Mutex::new(String::new())),
            subscriptions: Arc::new(Mutex::new(Vec::new())),
            device_uuid: Uuid::new_v4().to_string(),
        }
    }

    fn push(&self, action: &str, url: Option<String>, title: Option<String>, seconds: Option<f64>, volume: Option<u8>) {
        let mut cmd = self.command.lock().unwrap();
        cmd.seq += 1;
        cmd.action = action.to_string();
        cmd.url = url;
        cmd.title = title;
        cmd.seconds = seconds;
        cmd.volume = volume;
    }

    pub fn command(&self) -> DlnaCommand {
        self.command.lock().unwrap().clone()
    }

    pub fn report_position(&self, position: f64, duration: f64) {
        *self.position.lock().unwrap() = position;
        *self.duration.lock().unwrap() = duration;
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        json!({
            "lastUri": self.last_uri.lock().unwrap().clone(),
            "mediaError": self.media_error.lock().unwrap().clone()
        })
    }
}

#[derive(Clone)]
pub struct UpnpRouterState {
    pub upnp: UpnpState,
    pub ip: String,
    pub port: u16,
}

pub fn router(state: UpnpRouterState) -> Router {
    Router::new()
        .route("/description.xml", get(description))
        .route("/AVTransport.xml", get(scpd_avtransport))
        .route("/RenderingControl.xml", get(scpd_rendering))
        .route("/ConnectionManager.xml", get(scpd_connection))
        .route("/control", post(control))
        .route("/event", any(event))
        .route("/media", get(media_proxy))
        .route("/dlna-status", get(dlna_status))
        .with_state(state)
}

fn base(state: &UpnpRouterState) -> String {
    format!("http://{}:{}", state.ip, state.port)
}

async fn description(State(state): State<UpnpRouterState>) -> Response<Body> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
<specVersion><major>1</major><minor>0</minor></specVersion>
<URLBase>{base}</URLBase>
<device>
<deviceType>{DEVICE_TYPE}</deviceType>
<friendlyName>MaoShare 投屏接收端</friendlyName>
<manufacturer>MiaoSoft</manufacturer>
<modelName>MaoShare</modelName>
<modelNumber>1</modelNumber>
<UDN>uuid:{uuid}</UDN>
<presentationURL>{base}/</presentationURL>
<serviceList>
<service><serviceType>{AVTRANSPORT}</serviceType><serviceId>urn:upnp-org:serviceId:AVTransport</serviceId><SCPDURL>/AVTransport.xml</SCPDURL><controlURL>/control</controlURL><eventSubURL>/event</eventSubURL></service>
<service><serviceType>{RENDERING}</serviceType><serviceId>urn:upnp-org:serviceId:RenderingControl</serviceId><SCPDURL>/RenderingControl.xml</SCPDURL><controlURL>/control</controlURL><eventSubURL>/event</eventSubURL></service>
<service><serviceType>{CONNECTION}</serviceType><serviceId>urn:upnp-org:serviceId:ConnectionManager</serviceId><SCPDURL>/ConnectionManager.xml</SCPDURL><controlURL>/control</controlURL><eventSubURL>/event</eventSubURL></service>
</serviceList>
</device>
</root>"#,
        base = base(&state),
        uuid = state.upnp.device_uuid,
    );
    xml_response(xml)
}

fn scpd(actions: &[(&str, &[&str])]) -> String {
    let action_xml: String = actions
        .iter()
        .map(|(name, args)| {
            let args_xml: String = args
                .iter()
                .map(|a| format!("<argument><name>{a}</name><direction>out</direction><relatedStateVariable>{a}</relatedStateVariable></argument>"))
                .collect();
            format!("<action><name>{name}</name><argumentList>{args_xml}</argumentList></action>")
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<scpd xmlns="urn:schemas-upnp-org:service-1-0">
<specVersion><major>1</major><minor>0</minor></specVersion>
<actionList>{action_xml}</actionList>
<serviceStateTable>
<stateVariable sendEvents="no"><name>CurrentTransportState</name><dataType>string</dataType></stateVariable>
<stateVariable sendEvents="no"><name>CurrentURI</name><dataType>string</dataType></stateVariable>
<stateVariable sendEvents="no"><name>CurrentVolume</name><dataType>ui2</dataType></stateVariable>
<stateVariable sendEvents="no"><name>SinkProtocolInfo</name><dataType>string</dataType></stateVariable>
<stateVariable sendEvents="no"><name>SourceProtocolInfo</name><dataType>string</dataType></stateVariable>
</serviceStateTable>
</scpd>"#
    )
}

async fn scpd_avtransport() -> Response<Body> {
    xml_response(scpd(&[
        ("SetAVTransportURI", &[]),
        ("Play", &[]),
        ("Pause", &[]),
        ("Stop", &[]),
        ("Seek", &[]),
        ("GetTransportInfo", &["CurrentTransportState"]),
        ("GetPositionInfo", &["TrackDuration", "TrackMetaData", "TrackURI", "RelTime", "AbsTime"]),
        ("GetMediaInfo", &["MediaDuration", "CurrentURI", "CurrentURIMetaData"]),
    ]))
}

async fn scpd_rendering() -> Response<Body> {
    xml_response(scpd(&[
        ("SetVolume", &[]),
        ("GetVolume", &["CurrentVolume"]),
        ("SetMute", &[]),
        ("GetMute", &["Mute"]),
    ]))
}

async fn scpd_connection() -> Response<Body> {
    xml_response(scpd(&[("GetProtocolInfo", &["Source", "Sink"])]))
}

fn xml_response(body: String) -> Response<Body> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/xml; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(body))
        .unwrap()
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn extract_action(body: &str) -> String {
    for action in [
        "SetAVTransportURI", "GetMediaInfo", "GetTransportInfo", "GetPositionInfo",
        "SetVolume", "GetVolume", "GetProtocolInfo", "Play", "Pause", "Stop", "Seek",
    ] {
        if body.contains(&format!("<u:{action}")) || body.contains(&format!("<{action}")) {
            return action.to_string();
        }
    }
    String::new()
}

fn extract_arg(body: &str, name: &str) -> String {
    for (open, close) in [
        (format!("<{name}>"), format!("</{name}>")),
        (format!("<u:{name}>"), format!("</u:{name}>")),
    ] {
        if let Some(start) = body.find(&open) {
            let from = start + open.len();
            if let Some(end) = body[from..].find(&close) {
                return xml_unescape(&body[from..from + end]);
            }
        }
    }
    String::new()
}

fn soap(service: &str, action: &str, body: String) -> Response<Body> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
<s:Body><u:{action}Response xmlns:u="{service}">{body}</u:{action}Response></s:Body>
</s:Envelope>"#
    );
    xml_response(xml)
}

async fn control(State(state): State<UpnpRouterState>, body: String) -> Response<Body> {
    let action = extract_action(&body);
    if action.is_empty() {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("unknown action"))
            .unwrap();
    }

    match action.as_str() {
        "SetAVTransportURI" => {
            let uri = extract_arg(&body, "CurrentURI");
            let meta = extract_arg(&body, "CurrentURIMetaData");
            *state.upnp.uri.lock().unwrap() = uri.clone();
            *state.upnp.last_uri.lock().unwrap() = uri.clone();
            *state.upnp.media_error.lock().unwrap() = String::new();
            *state.upnp.metadata.lock().unwrap() = meta.clone();
            *state.upnp.transport.lock().unwrap() = "STOPPED".to_string();
            let title = extract_title(&meta);
            state.upnp.push("media", Some(state.upnp.uri.lock().unwrap().clone()), Some(title), None, None);
            soap(AVTRANSPORT, &action, String::new())
        }
        "Play" => {
            let previous = state.upnp.transport.lock().unwrap().clone();
            let uri = state.upnp.uri.lock().unwrap().clone();
            let title = extract_title(&state.upnp.metadata.lock().unwrap());
            *state.upnp.transport.lock().unwrap() = "PLAYING".to_string();
            // 控制点常在 400ms 轮询前连续发送 SetAVTransportURI + Play。
            // 若 Play 覆盖了 media 指令，接收端永远不会加载视频。
            if previous == "STOPPED" && !uri.is_empty() {
                state.upnp.push("media", Some(uri), Some(title), None, None);
            } else {
                state.upnp.push("play", None, None, None, None);
            }
            soap(AVTRANSPORT, &action, String::new())
        }
        "Pause" => {
            *state.upnp.transport.lock().unwrap() = "PAUSED_PLAYBACK".to_string();
            state.upnp.push("pause", None, None, None, None);
            soap(AVTRANSPORT, &action, String::new())
        }
        "Stop" => {
            *state.upnp.transport.lock().unwrap() = "STOPPED".to_string();
            state.upnp.push("stop", None, None, None, None);
            soap(AVTRANSPORT, &action, String::new())
        }
        "Seek" => {
            let target = extract_arg(&body, "Target").parse::<f64>().unwrap_or(0.0);
            state.upnp.push("seek", None, None, Some(target), None);
            soap(AVTRANSPORT, &action, String::new())
        }
        "GetTransportInfo" => {
            let t = state.upnp.transport.lock().unwrap().clone();
            soap(
                AVTRANSPORT,
                &action,
                format!("<CurrentTransportState>{t}</CurrentTransportState><CurrentTransportStatus>OK</CurrentTransportStatus><CurrentSpeed>1</CurrentSpeed>"),
            )
        }
        "GetPositionInfo" => {
            let duration = format_duration(*state.upnp.duration.lock().unwrap());
            let position = format_duration(*state.upnp.position.lock().unwrap());
            let uri = escape_xml(&*state.upnp.uri.lock().unwrap());
            let meta = escape_xml(&*state.upnp.metadata.lock().unwrap());
            soap(
                AVTRANSPORT,
                &action,
                format!("<Track>1</Track><TrackDuration>{duration}</TrackDuration><TrackMetaData>{meta}</TrackMetaData><TrackURI>{uri}</TrackURI><RelTime>{position}</RelTime><AbsTime>{position}</AbsTime><RelCount>0</RelCount><AbsCount>0</AbsCount>"),
            )
        }
        "GetMediaInfo" => {
            let duration = format_duration(*state.upnp.duration.lock().unwrap());
            let uri = escape_xml(&*state.upnp.uri.lock().unwrap());
            let meta = escape_xml(&*state.upnp.metadata.lock().unwrap());
            soap(
                AVTRANSPORT,
                &action,
                format!("<NrTracks>1</NrTracks><MediaDuration>{duration}</MediaDuration><CurrentURI>{uri}</CurrentURI><CurrentURIMetaData>{meta}</CurrentURIMetaData><NextURI></NextURI><NextURIMetaData></NextURIMetaData><PlayMedium>NETWORK</PlayMedium><RecordMedium>NOT_IMPLEMENTED</RecordMedium><WriteStatus>NOT_IMPLEMENTED</WriteStatus>"),
            )
        }
        "SetVolume" => {
            let v = extract_arg(&body, "DesiredVolume").parse::<u8>().unwrap_or(60);
            *state.upnp.volume.lock().unwrap() = v;
            state.upnp.push("volume", None, None, None, Some(v));
            soap(RENDERING, &action, String::new())
        }
        "GetVolume" => {
            let v = *state.upnp.volume.lock().unwrap();
            soap(RENDERING, &action, format!("<CurrentVolume>{v}</CurrentVolume>"))
        }
        "SetMute" => soap(RENDERING, &action, String::new()),
        "GetMute" => soap(RENDERING, &action, "<Mute>0</Mute>".to_string()),
        "GetProtocolInfo" => soap(
            CONNECTION,
            &action,
            format!("<Source></Source><Sink>{}</Sink>", "http-get:*:video/*:*"),
        ),
        _ => Response::builder().status(StatusCode::BAD_REQUEST).body(Body::from("unsupported")).unwrap(),
    }
}

fn format_duration(seconds: f64) -> String {
    if seconds <= 0.0 { return "0:00:00".to_string(); }
    let total = seconds.floor() as u64;
    format!("{}:{:02}:{:02}", total / 3600, (total / 60) % 60, total % 60)
}

fn extract_title(meta: &str) -> String {
    let plain = xml_unescape(meta);
    if let Some(start) = plain.find("<dc:title>") {
        let from = start + 10;
        if let Some(end) = plain[from..].find("</dc:title>") {
            return plain[from..from + end].to_string();
        }
    }
    "DLNA 视频".to_string()
}

async fn event(
    method: axum::http::Method,
    headers: HeaderMap,
    State(state): State<UpnpRouterState>,
) -> Response<Body> {
    if method.as_str() == "UNSUBSCRIBE" {
        return Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap();
    }
    let sid = headers
        .get("SID")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| format!("uuid:{}", Uuid::new_v4()));
    let callback = headers
        .get("CALLBACK")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut subs = state.upnp.subscriptions.lock().unwrap();
    subs.retain(|(s, _)| s != &sid);
    subs.push((sid.clone(), callback));
    Response::builder()
        .status(StatusCode::OK)
        .header("SID", HeaderValue::from_str(&sid).unwrap())
        .header("TIMEOUT", "Second-1800")
        .body(Body::empty())
        .unwrap()
}

#[derive(Deserialize)]
struct MediaQuery {
    url: String,
}

async fn dlna_status(State(state): State<UpnpRouterState>) -> Response<Body> {
    let cmd = state.upnp.command();
    let transport = state.upnp.transport.lock().unwrap().clone();
    let duration = *state.upnp.duration.lock().unwrap();
    let position = *state.upnp.position.lock().unwrap();
    let body = json!({
        "command": cmd,
        "transport": transport,
        "duration": duration,
        "position": position,
        "lastUri": state.upnp.last_uri.lock().unwrap().clone(),
        "mediaError": state.upnp.media_error.lock().unwrap().clone()
    }).to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

async fn media_proxy(
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
    State(state): State<UpnpRouterState>,
) -> Response<Body> {
    let referer = if query.url.contains("bilibili") {
        "https://www.bilibili.com/"
    } else if query.url.contains("iqiyi") {
        "https://www.iqiyi.com/"
    } else {
        "https://www.baidu.com/"
    };
    let path = query.url.split('?').next().unwrap_or("").to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        return transcode_hls(&query.url, referer, state).await;
    }
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(60)).build() {
        Ok(c) => c,
        Err(_) => return bad_gateway(),
    };
    let mut req = client
        .get(&query.url)
        .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15")
        .header(header::REFERER, referer);
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range.clone());
    }
    let upstream = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("片源连接失败: {e}");
            *state.upnp.media_error.lock().unwrap() = msg;
            return bad_gateway();
        }
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    if !upstream.status().is_success() {
        let msg = format!("片源返回 HTTP {}", upstream.status().as_u16());
        *state.upnp.media_error.lock().unwrap() = msg;
        return Response::builder().status(upstream.status()).body(Body::empty()).unwrap();
    }
    let content_type = upstream.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if content_type.contains("mpegurl") {
        drop(upstream);
        return transcode_hls(&query.url, referer, state).await;
    }
    let mut builder = Response::builder().status(status);
    for key in [header::CONTENT_TYPE, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::CONTENT_LENGTH] {
        if let Some(value) = upstream.headers().get(&key) {
            builder = builder.header(key, value.clone());
        }
    }
    builder = builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    let stream = upstream.bytes_stream().map(|r| r.map_err(std::io::Error::other));
    builder.body(Body::from_stream(stream)).unwrap()
}

async fn transcode_hls(url: &str, referer: &str, state: UpnpRouterState) -> Response<Body> {
    let ffmpeg = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "ffmpeg"]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
        .unwrap_or("ffmpeg");
    let mut command = Command::new(ffmpeg);
    command.args([
        "-hide_banner", "-loglevel", "error", "-nostdin",
        "-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "2",
        "-headers", &format!("Referer: {referer}\r\nUser-Agent: Mozilla/5.0\r\n"),
        "-i", url,
        "-map", "0:v:0", "-map", "0:a:0?",
        "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency",
        "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k",
        "-f", "mpegts", "pipe:1",
    ]);
    command.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("无法启动 FFmpeg 转码: {e}");
            *state.upnp.media_error.lock().unwrap() = msg;
            return bad_gateway();
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => return bad_gateway(),
    };
    let stream = ReaderStream::new(stdout).chain(futures::stream::once(async move {
        let _ = child.wait().await;
        Ok::<_, std::io::Error>(Bytes::new())
    }));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp2t")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn bad_gateway() -> Response<Body> {
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .body(Body::empty())
        .unwrap()
}

/// 启动 SSDP 发现：回应 M-SEARCH 并定期广播 ssdp:alive
pub async fn start_ssdp(
    state: UpnpState,
    ip: String,
    port: u16,
) -> Result<tokio::task::AbortHandle, String> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| format!("创建 SSDP 套接字失败: {e}"))?;
    sock.set_reuse_address(true).map_err(|e| e.to_string())?;
    sock.set_multicast_ttl_v4(2).ok();
    sock.set_nonblocking(true).map_err(|e| e.to_string())?;
    sock.bind(&SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 1900).into())
        .map_err(|e| format!("绑定 1900 端口失败: {e}"))?;
    sock.join_multicast_v4(&Ipv4Addr::new(239, 255, 255, 250), &Ipv4Addr::UNSPECIFIED)
        .map_err(|e| e.to_string())?;
    let std_socket: StdUdpSocket = sock.into();
    let socket = UdpSocket::from_std(std_socket).map_err(|e| e.to_string())?;
    let socket = Arc::new(socket);

    let uuid = state.device_uuid.clone();
    let target = format!("http://{}:{}/description.xml", ip, port);
    let location = target.clone();
    let uuid_search = uuid.clone();

    let task = tokio::spawn(async move {
        let notify_socket = socket.clone();
        let _ = send_notify(&notify_socket, &location, &uuid_search).await;
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        let mut buf = vec![0u8; 65535];
        loop {
            tokio::select! {
                received = socket.recv_from(&mut buf) => {
                    if let Ok((len, src)) = received {
                        let text = String::from_utf8_lossy(&buf[..len]);
                        if text.to_ascii_uppercase().contains("M-SEARCH") {
                            let st = header_value(&text, "st").unwrap_or_default();
                            let (st_out, usn_out) = match st.as_str() {
                                s if s.contains("AVTransport") => (
                                    AVTRANSPORT.to_string(),
                                    format!("uuid:{uuid}::{AVTRANSPORT}"),
                                ),
                                "upnp:rootdevice" => (
                                    "upnp:rootdevice".to_string(),
                                    format!("uuid:{uuid}::upnp:rootdevice"),
                                ),
                                _ => (
                                    DEVICE_TYPE.to_string(),
                                    format!("uuid:{uuid}::{DEVICE_TYPE}"),
                                ),
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nOPT: \"http://schemas.upnp.org/upnp/1/0/\"; ns=01\r\nSERVER: MaoShare/0.1 UPnP/1.0\r\nST: {st_out}\r\nUSN: {usn_out}\r\nBOOTID.UPNP.ORG: 1\r\nCONFIGID.UPNP.ORG: 1\r\n\r\n"
                            );
                            let _ = socket.send_to(response.as_bytes(), src).await;
                        }
                    }
                }
                _ = ticker.tick() => {
                    let _ = send_notify(&socket, &location, &uuid).await;
                }
            }
        }
    });
    Ok(task.abort_handle())
}

fn header_value(text: &str, name: &str) -> Option<String> {
    for line in text.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

async fn send_notify(socket: &UdpSocket, location: &str, uuid: &str) -> Result<(), String> {
    let dest: SocketAddr = SSDP_ADDR.parse().unwrap();
    for nt in [DEVICE_TYPE, AVTRANSPORT, RENDERING, CONNECTION] {
        let usn = if nt == DEVICE_TYPE {
            format!("uuid:{uuid}::{DEVICE_TYPE}")
        } else {
            format!("uuid:{uuid}::{nt}")
        };
        let msg = format!(
            "NOTIFY * HTTP/1.1\r\nHOST: {SSDP_ADDR}\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {nt}\r\nNTS: ssdp:alive\r\nSERVER: MaoShare/0.1 UPnP/1.0\r\nUSN: {usn}\r\nBOOTID.UPNP.ORG: 1\r\nCONFIGID.UPNP.ORG: 1\r\n\r\n"
        );
        let _ = socket.send_to(msg.as_bytes(), dest).await;
    }
    Ok(())
}

pub fn json_of(cmd: &DlnaCommand) -> serde_json::Value {
    json!({
        "seq": cmd.seq,
        "action": cmd.action,
        "url": cmd.url,
        "title": cmd.title,
        "seconds": cmd.seconds,
        "volume": cmd.volume,
    })
}
