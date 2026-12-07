//! MaoShare 桌面设备发现：UDP 广播扫描与应答。

use serde_json::json;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::task::AbortHandle;

pub const DISCOVERY_PORT: u16 = 17894;
const MAGIC: &str = "MAOSHARE_DISCOVER_V1";

/// 判断地址是否属于本机，避免扫描到自己的 MaoShare。
pub fn is_local_ip(ip: &str) -> bool {
    if ip == "127.0.0.1" || ip == "localhost" || ip == "::1" {
        return true;
    }
    local_ip_address::list_afinet_netifas()
        .map(|items| items.into_iter().any(|(_, addr)| addr.to_string() == ip))
        .unwrap_or(false)
}

pub async fn start(name: Arc<Mutex<String>>, ip: String) -> Result<AbortHandle, String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))
        .await
        .map_err(|e| format!("设备发现端口绑定失败: {e}"))?;
    socket.set_broadcast(true).map_err(|e| e.to_string())?;
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        loop {
            if let Ok((len, from)) = socket.recv_from(&mut buf).await {
                let text = String::from_utf8_lossy(&buf[..len]);
                if !text.trim().eq_ignore_ascii_case(MAGIC) {
                    continue;
                }
                let device_name = name.lock().unwrap().clone();
                let reply = json!({
                    "id": "maoshare",
                    "name": device_name,
                    "ip": ip,
                    "port": 17893
                }).to_string();
                let _ = socket.send_to(reply.as_bytes(), from).await;
            }
        }
    });
    Ok(task.abort_handle())
}

pub async fn scan() -> Vec<serde_json::Value> {
    let mut found = Vec::new();
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(s) => s,
        Err(_) => return found,
    };
    if socket.set_broadcast(true).is_err() {
        return found;
    }
    let target = (Ipv4Addr::BROADCAST, DISCOVERY_PORT);
    if socket.send_to(MAGIC.as_bytes(), target).await.is_err() {
        return found;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1800);
    let mut buf = [0u8; 1024];
    while tokio::time::Instant::now() < deadline {
        let wait = deadline - tokio::time::Instant::now();
        if let Ok(Ok((len, from))) = tokio::time::timeout(wait, socket.recv_from(&mut buf)).await {
            if let Ok(mut item) = serde_json::from_slice::<serde_json::Value>(&buf[..len]) {
                if item.get("id").and_then(|v| v.as_str()) != Some("maoshare") {
                    continue;
                }
                if let Some(ip) = from.ip().to_string().strip_prefix("::ffff:") {
                    item["ip"] = serde_json::Value::String(ip.to_string());
                }
                if item.get("ip").and_then(|v| v.as_str()).map(is_local_ip).unwrap_or(false) {
                    continue;
                }
                if !found.iter().any(|v| v.get("ip") == item.get("ip")) {
                    found.push(item);
                }
            }
        } else {
            break;
        }
    }
    found
}
