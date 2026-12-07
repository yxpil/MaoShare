mod capture;
mod discover;
mod dlna_client;
mod server;
mod upnp;

use server::{RunningServer, ServerConfig};
use serde::Serialize;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use tauri::{Manager, State};

const DEFAULT_LOCAL_PORT: u16 = 17890;
const DEFAULT_LAN_PORT: u16 = 17891;

#[derive(Clone, Default)]
struct AppState {
    server: Arc<Mutex<Option<RunningServer>>>,
    config: Arc<Mutex<ServerConfig>>,
    error: Arc<Mutex<Option<String>>>,
    upnp: upnp::UpnpState,
    device_name: Arc<Mutex<String>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerStatus {
    running: bool,
    local_port: u16,
    lan_port: u16,
    url: String,
    dlna_port: u16,
    desktop_signal_port: u16,
    addresses: Vec<String>,
    error: Option<String>,
}

fn build_status(state: &AppState) -> ServerStatus {
    let config = state.config.lock().unwrap().clone();
    let running = state.server.lock().unwrap().is_some();
    let address = config
        .addresses
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    ServerStatus {
        running,
        local_port: config.local_port,
        lan_port: config.lan_port,
        url: format!("https://{}:{}", address, config.lan_port),
        dlna_port: config.lan_port + 1,
        desktop_signal_port: config.lan_port + 2,
        addresses: config.addresses.clone(),
        error: state.error.lock().unwrap().clone(),
    }
}

fn scan_addresses() -> Vec<String> {
    let mut ips: Vec<String> = Vec::new();
    if let Ok(interfaces) = local_ip_address::list_afinet_netifas() {
        for (_, ip) in interfaces {
            if let IpAddr::V4(v4) = ip {
                if v4.is_private() && !v4.is_loopback() && !v4.is_link_local() {
                    let s = v4.to_string();
                    if !ips.contains(&s) {
                        ips.push(s);
                    }
                }
            }
        }
    }
    if ips.is_empty() {
        if let Ok(ip) = local_ip_address::local_ip() {
            ips.push(ip.to_string());
        }
    }
    ips.sort_by_key(|s| {
        let parts: Vec<u8> = s.split('.').filter_map(|p| p.parse().ok()).collect();
        parts
    });
    ips
}

#[tauri::command]
fn get_status(state: State<'_, AppState>) -> ServerStatus {
    build_status(&state)
}

#[tauri::command]
async fn capture_screen_frame() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(capture::capture_primary_jpeg)
        .await
        .map_err(|e| format!("采集任务失败: {e}"))?
}

#[tauri::command]
async fn scan_maoshare_devices() -> Vec<serde_json::Value> {
    discover::scan().await
}

#[tauri::command]
async fn scan_dlna_renderers() -> Vec<serde_json::Value> {
    dlna_client::scan().await
}

#[tauri::command]
async fn cast_to_dlna(control: String, media_url: String, title: String) -> Result<(), String> {
    dlna_client::cast(control, media_url, title).await
}

#[tauri::command]
fn get_addresses() -> Vec<String> {
    scan_addresses()
}

#[tauri::command]
fn set_device_name(name: String, state: State<'_, AppState>) -> Result<String, String> {
    let name = name.trim().chars().take(40).collect::<String>();
    if name.is_empty() {
        return Err("设备名称不能为空".to_string());
    }
    *state.device_name.lock().unwrap() = name.clone();
    if let Some(server) = state.server.lock().unwrap().as_ref() {
        server.set_device_name(name.clone());
    }
    Ok(name)
}

#[tauri::command]
fn get_dlna_command(state: State<'_, AppState>) -> serde_json::Value {
    upnp::json_of(&state.upnp.command())
}

#[tauri::command]
fn report_dlna_position(position: f64, duration: f64, state: State<'_, AppState>) {
    state.upnp.report_position(position, duration);
}

#[tauri::command]
fn get_dlna_diagnostics(state: State<'_, AppState>) -> serde_json::Value {
    state.upnp.diagnostics()
}

#[tauri::command]
fn get_qr_svg(state: State<'_, AppState>) -> Result<String, String> {
    let config = state.config.lock().unwrap().clone();
    let address = config
        .addresses
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    server::qr_svg(&format!("https://{}:{}", address, config.lan_port))
}

#[tauri::command]
async fn start_server(
    local_port: Option<u16>,
    lan_port: Option<u16>,
    state: State<'_, AppState>,
) -> Result<ServerStatus, String> {
    stop_server_inner(&state);
    let addresses = scan_addresses();
    let config = ServerConfig {
        local_port: local_port.unwrap_or(DEFAULT_LOCAL_PORT),
        lan_port: lan_port.unwrap_or(DEFAULT_LAN_PORT),
        addresses,
    };
    *state.config.lock().unwrap() = config.clone();
    match server::start(config, state.upnp.clone(), state.device_name.clone()).await {
        Ok(handle) => {
            *state.server.lock().unwrap() = Some(handle);
            *state.error.lock().unwrap() = None;
            Ok(build_status(&state))
        }
        Err(e) => {
            *state.error.lock().unwrap() = Some(e.clone());
            Err(e)
        }
    }
}

#[tauri::command]
fn set_primary_address(address: String, state: State<'_, AppState>) -> Result<ServerStatus, String> {
    let mut config = state.config.lock().unwrap().clone();
    if !config.addresses.contains(&address) {
        return Err("该地址不在当前网络列表中".to_string());
    }
    config.addresses.retain(|a| a != &address);
    config.addresses.insert(0, address.clone());
    *state.config.lock().unwrap() = config.clone();
    let url = format!("https://{}:{}", address, config.lan_port);
    if let Some(server) = state.server.lock().unwrap().as_ref() {
        server.set_lan_url(url);
    }
    Ok(build_status(&state))
}

#[tauri::command]
fn stop_server(state: State<'_, AppState>) -> ServerStatus {
    stop_server_inner(&state);
    build_status(&state)
}

fn stop_server_inner(state: &AppState) {
    if let Some(server) = state.server.lock().unwrap().take() {
        server.shutdown();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let state = AppState::default();
            *state.device_name.lock().unwrap() = std::env::var("HOSTNAME")
                .unwrap_or_else(|_| "MaoShare 电脑".to_string());
            *state.config.lock().unwrap() = ServerConfig {
                local_port: DEFAULT_LOCAL_PORT,
                lan_port: DEFAULT_LAN_PORT,
                addresses: scan_addresses(),
            };
            app.manage(state.clone());

            // 应用启动即开启服务，窗口打开时可直接连接信令
            tauri::async_runtime::spawn(async move {
                let config = state.config.lock().unwrap().clone();
                match server::start(config, state.upnp.clone(), state.device_name.clone()).await {
                    Ok(handle) => {
                        *state.server.lock().unwrap() = Some(handle);
                    }
                    Err(e) => {
                        *state.error.lock().unwrap() = Some(e);
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            capture_screen_frame,
            scan_maoshare_devices,
            scan_dlna_renderers,
            cast_to_dlna,
            get_addresses,
            set_device_name,
            get_qr_svg,
            get_dlna_command,
            get_dlna_diagnostics,
            report_dlna_position,
            start_server,
            stop_server,
            set_primary_address
        ])
        .run(tauri::generate_context!())
        .expect("error while running MaoShare");
}
