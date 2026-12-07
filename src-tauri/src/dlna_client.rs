//! DLNA 控制端：发现并控制其他 MediaRenderer（机顶盒、电视等）。

use futures::{stream, StreamExt};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;
use tokio::net::UdpSocket;

const SSDP: &str = "239.255.255.250:1900";
const BROADCAST: &str = "255.255.255.255:1900";
const AVTRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";

fn local_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut addresses: Vec<_> = if_addrs::get_if_addrs().ok().unwrap_or_default()
        .into_iter().filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        }).collect();
    if addresses.is_empty() {
        if let Ok(ip) = local_ip_address::local_ip() {
            if let std::net::IpAddr::V4(ip) = ip { addresses.push(ip); }
        }
    }
    addresses.sort();
    addresses.dedup();
    addresses
}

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
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5))
        .user_agent("MaoShare/0.1 DLNA").build().ok()?;
    // 部分电视首次描述文档请求会超时，快速重试一次可明显减少漏设备。
    let response = match client.get(location).send().await {
        Ok(response) if response.status().is_success() => response,
        _ => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            client.get(location).send().await.ok()?.error_for_status().ok()?
        }
    };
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

async fn scan_socket(address: Ipv4Addr) -> Vec<String> {
    use socket2::{Domain, Protocol, Socket, Type};
    let bind_address = SocketAddrV4::new(address, 0);
    let std_socket = match Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) {
        Ok(socket) => socket,
        Err(_) => return Vec::new(),
    };
    if std_socket.set_reuse_address(true).is_err()
        || std_socket.set_nonblocking(true).is_err()
        || std_socket.bind(&bind_address.into()).is_err()
        || std_socket.set_broadcast(true).is_err()
        || std_socket.join_multicast_v4(&Ipv4Addr::new(239, 255, 255, 250), &address).is_err() {
        return Vec::new();
    }
    let std_udp: std::net::UdpSocket = std_socket.into();
    let socket = match UdpSocket::from_std(std_udp) { Ok(socket) => socket, Err(_) => return Vec::new() };
    let requests = [
        ("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n", SSDP),
        ("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: upnp:rootdevice\r\n\r\n", SSDP),
        ("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n", BROADCAST),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut ticker = tokio::time::interval(Duration::from_millis(800));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut locations = HashSet::new();
    let mut buf = [0u8; 8192];
    loop {
        tokio::select! {
            _ = ticker.tick(), if tokio::time::Instant::now() < deadline => {
                for (request, target) in requests {
                    let _ = socket.send_to(request.as_bytes(), target).await;
                }
            }
            result = socket.recv_from(&mut buf) => {
                let (len, _) = match result { Ok(value) => value, Err(_) => continue };
                let text = String::from_utf8_lossy(&buf[..len]);
                for line in text.lines() {
                    let (key, value) = match line.split_once(':') { Some(pair) => pair, None => continue };
                    if key.trim().eq_ignore_ascii_case("location") {
                        locations.insert(value.trim().to_string());
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => break,
        }
    }
    locations.into_iter().collect()
}

pub async fn scan() -> Vec<Value> {
    let local_addresses = local_ipv4_addresses();
    let mut tasks = Vec::new();
    for address in &local_addresses {
        tasks.push(tokio::spawn(scan_socket(*address)));
    }
    // 默认套接字作为兜底，兼容无法枚举网卡的平台。
    tasks.push(tokio::spawn(scan_socket(Ipv4Addr::UNSPECIFIED)));
    let mut locations = HashSet::new();
    for task in tasks {
        if let Ok(mut found) = task.await { for location in found.drain(..) { locations.insert(location); } }
    }
    let local_set: HashSet<String> = local_addresses.iter().map(ToString::to_string).collect();
    let locations: Vec<_> = locations.into_iter().filter(|location| {
        reqwest::Url::parse(location).ok().and_then(|url| url.host_str().map(ToOwned::to_owned))
            .map(|host| host != "127.0.0.1" && host != "localhost" && !local_set.contains(&host)).unwrap_or(false)
    }).collect();
    let devices: Vec<_> = stream::iter(locations).map(|location| async move {
        renderer_info(&location).await
    }).buffer_unordered(12).filter_map(|device| async move { device }).collect().await;
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for device in devices {
        let identity = device["udn"].as_str().filter(|value| !value.is_empty()).map(ToOwned::to_owned)
            .unwrap_or_else(|| device["location"].as_str().unwrap_or_default().to_string());
        if seen.insert(identity) { unique.push(device); }
    }
    unique.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    unique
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
