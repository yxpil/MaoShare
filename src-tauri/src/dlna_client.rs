//! DLNA 控制端：发现并控制其他 MediaRenderer（机顶盒、电视等）。

use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::UdpSocket;

const SSDP: &str = "239.255.255.250:1900";
const AVTRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";

fn xml_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

fn tag(block: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)? + start;
    Some(xml_unescape(&block[start..end]))
}

fn xml_unescape(value: &str) -> String {
    value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"")
        .replace("&apos;", "'").replace("&amp;", "&")
}

async fn renderer_info(location: &str) -> Option<Value> {
    let response = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().ok()?
        .get(location).send().await.ok()?;
    let xml = response.text().await.ok()?;
    let name = tag(&xml, "friendlyName").unwrap_or_else(|| "DLNA 接收设备".to_string());
    let udn = tag(&xml, "UDN").unwrap_or_default();
    let av = xml.split("<service>").skip(1).find_map(|part| {
        let block = part.split("</service>").next()?;
        if tag(block, "serviceType").as_deref() == Some(AVTRANSPORT) {
            tag(block, "controlURL").map(|path| (block.to_string(), path))
        } else { None }
    });
    let (_, control_path) = av?;
    let base = reqwest::Url::parse(location).ok()?;
    let control = base.join(&control_path).ok()?.to_string();
    Some(json!({"name": name, "udn": udn, "location": location, "control": control}))
}

pub async fn scan() -> Vec<Value> {
    let mut devices = Vec::new();
    let socket = match UdpSocket::bind("0.0.0.0:0").await { Ok(s) => s, Err(_) => return devices };
    let request = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";
    if socket.send_to(request.as_bytes(), SSDP).await.is_err() { return devices; }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2500);
    let mut locations = Vec::new();
    let mut buf = [0u8; 8192];
    while tokio::time::Instant::now() < deadline {
        let recv = socket.recv_from(&mut buf).await;
        let (len, _) = match recv { Ok(v) => v, Err(_) => break };
        let text = String::from_utf8_lossy(&buf[..len]);
        let location = text.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            if key.trim().eq_ignore_ascii_case("location") { Some(value.trim().to_string()) } else { None }
        });
        if let Some(location) = location {
            if !locations.contains(&location) { locations.push(location); }
        }
    }
    for location in locations {
        if let Ok(url) = reqwest::Url::parse(&location) {
            if url.host_str().map(crate::discover::is_local_ip).unwrap_or(false) {
                continue;
            }
        }
        if let Some(info) = renderer_info(&location).await {
            if !devices.iter().any(|item| item["location"] == info["location"]) { devices.push(info); }
        }
    }
    devices
}

async fn soap(control: &str, action: &str, body: String) -> Result<(), String> {
    let envelope = format!("<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{AVTRANSPORT}\">{body}</u:{action}></s:Body></s:Envelope>");
    let response = reqwest::Client::builder().timeout(Duration::from_secs(8)).build()
        .map_err(|e| e.to_string())?
        .post(control)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{AVTRANSPORT}#{action}\""))
        .body(envelope).send().await.map_err(|e| format!("无法控制 DLNA 设备: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("DLNA 设备返回 HTTP {}", response.status().as_u16()));
    }
    Ok(())
}

pub async fn cast(control: String, media_url: String, title: String) -> Result<(), String> {
    let media_url = media_url.trim().to_string();
    if !(media_url.starts_with("http://") || media_url.starts_with("https://")) {
        return Err("请填写机顶盒可访问的 HTTP/HTTPS 视频地址".to_string());
    }
    let metadata = format!("<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title><upnp:class>object.item.videoItem</upnp:class></item></DIDL-Lite>", xml_escape(&title));
    soap(&control, "SetAVTransportURI", format!("<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{}</CurrentURIMetaData>", xml_escape(&media_url), xml_escape(&metadata))).await?;
    soap(&control, "Play", "<InstanceID>0</InstanceID><Speed>1</Speed>".to_string()).await
}
