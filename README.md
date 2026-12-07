# MaoShare

一个简洁、开放的局域网投屏工具：在电脑上运行 Tauri 2 应用，既可作为接收端让手机、平板或另一台电脑投屏，也可作为发送端把电脑画面投到另一台 MaoShare。

界面风格参考 `MiaoUI`：黑白胶囊、发丝线分组、柔光阴影、系统字体、明暗主题。

## 功能

- 接收端（Tauri 2 桌面应用）：显示画面、扫码/地址配对、设备列表、全屏/画中画/声音开关、明暗主题
- 桌面发送端：切换到「投到其他设备」，采集主显示器画面并通过 WebRTC 推送给另一台 MaoShare
- DLNA 控制端：扫描并控制机顶盒、智能电视等 MediaRenderer，把 HTTP/HTTPS 视频地址推送过去播放
- 发送端（纯网页，无需安装）：共享屏幕、摄像头、本地视频文件三种来源
- 信令与画面都在本地网络内流转，不经过第三方服务器
- 自签名 HTTPS + 局域网 WebSocket，浏览器可安全调用屏幕采集 API
- 支持多个设备轮流投屏，新设备自动接管
- **DLNA / UPnP MediaRenderer**：Bilibili、爱奇艺、腾讯视频等 App 的「投屏」按钮可以直接发现 MaoShare，媒体地址由本机代理播放；HLS/m3u8 自动通过 FFmpeg 转码为兼容性更好的 MPEG-TS

## 运行

```bash
cd MaoShare
npm install
npm run tauri dev      # 开发模式
npm run tauri build    # 生成 macOS .app / .dmg
```

开发时也可以直接把 `web/` 目录放进任意静态服务器预览界面，但信令和 WebRTC 需要桌面端服务运行。

### 多平台安装包

推送到 `main` 或在 GitHub Actions 页面手动运行 **Build desktop apps**，会构建以下平台：

| 平台 | 架构 | 安装包 |
|---|---|---|
| macOS | Apple Silicon / Intel | `.app`、`.dmg` |
| Windows | x64 | `.msi`、`.exe` |
| Linux | x64 | `.deb`、`.AppImage` |

构建产物位于对应工作流的 **Artifacts** 中。DLNA 的 HLS 转码需要目标系统自行安装 FFmpeg；未安装时仍可使用浏览器投屏及非 HLS 的 DLNA 片源。

## 使用

1. 打开 MaoShare，右下角会显示局域网地址（例如 `https://192.168.1.8:17891`）
2. 手机或另一台电脑连同一个 Wi-Fi，扫描应用里的二维码或输入该地址
3. 浏览器提示「证书风险 / 不是私密连接」时，选择 **高级 → 继续访问**（自签名证书，仅用于本机局域网）
4. 在网页上选择「屏幕」「摄像头」或「视频文件」，点击开始投屏

**电脑投到另一台电脑**：目标电脑打开 MaoShare 并停留在「接收投屏」；本机切换到「投到其他设备」，点击「扫描局域网设备」自动发现并选择目标，或手动输入目标电脑的局域网 IP / 投屏地址，再点击「连接并开始投屏」。桌面间信令使用明文 `ws://目标IP:17893`，避免 WebView 不信任自签名证书；开始后可以最小化本机窗口。当前发送主显示器画面（最高 1600px、约 10 FPS），不包含系统声音。macOS 首次使用需授予“屏幕录制”权限，Linux 需在 X11/Wayland 图形会话中运行。

**电脑投到机顶盒 / 电视**：在「投到其他设备」页面的「DLNA 设备」区域点击扫描，选择机顶盒或电视，再填写一个电脑和机顶盒都能访问的 HTTP/HTTPS 视频地址，点击推送。DLNA 推送的是视频文件或流地址，不是实时桌面画面；部分设备只支持特定编码或片源格式。

**用视频 App 投屏**：打开 Bilibili / 爱奇艺 / 腾讯视频等 App，点播放页的「投屏」按钮，在设备列表里选择 **MaoShare 投屏接收端**，即可把视频投过来。App 会自动发现同一局域网里的 MaoShare（DLNA/UPnP，SSDP 端口 1900，控制端口 17892）。部分 App 的片源有防盗链限制，若无法播放可改用网页投屏。

> 桌面浏览器（Chrome / Edge / Safari / Firefox）支持共享整个屏幕；多数手机浏览器不开放系统级屏幕采集，因此提供了摄像头和本地视频两种方式作为替代。

## 端口与协议

| 端口 | 绑定 | 用途 |
|---|---|---|
| 17890 | 127.0.0.1 | 接收端 WebView 的 HTTP / WebSocket 信令 |
| 17891 | 0.0.0.0 | 发送端网页、二维码、HTTPS / WSS 信令 |
| 17892 | 0.0.0.0 | DLNA/UPnP HTTP 控制、媒体代理 |
| 17893 | 0.0.0.0 | 桌面发送端之间的明文 WebSocket 信令 |
| 17894 | 0.0.0.0 (UDP) | MaoShare 局域网设备扫描与应答 |
| 1900 | 0.0.0.0 (UDP) | SSDP / DLNA 设备发现 |

信令是纯 JSON over WebSocket，消息类型：`offer` / `answer` / `ice` / `stop` / `bye` / `devices`。
前端与 Rust 后端代码都是敞开可读的，便于自行扩展认证、录制、多屏等能力。

## 目录

```
web/                 接收端界面（HTML/CSS/JS）
sender/              发送端网页，被 Rust 编译进二进制并由 HTTPS 服务直接提供
src-tauri/src/       信令服务、自签名证书、Tauri 命令
src-tauri/icons/     应用图标
```

## 说明

- 默认无密码，适合可信的家庭/办公室网络；公网环境请勿直接暴露端口
- 证书在每次启动时重新生成，只对当前局域网 IP 有效
- 首次在浏览器打开需要手动信任一次自签名证书
- DLNA 播放 HLS/m3u8 片源需要系统安装 FFmpeg（`brew install ffmpeg`）；应用会优先查找 `/opt/homebrew/bin/ffmpeg` 和 `/usr/local/bin/ffmpeg`
- 带 DRM 或严格签名校验的片源无法通过通用 DLNA 播放
