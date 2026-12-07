# MaoShare

一个简洁、开放的局域网投屏工具：在电脑上运行 Tauri 2 接收端，**任何同一局域网内的设备用浏览器打开一个地址**即可把画面投过来。

界面风格参考 `MiaoUI`：黑白胶囊、发丝线分组、柔光阴影、系统字体、明暗主题。

## 功能

- 接收端（Tauri 2 桌面应用）：显示画面、扫码/地址配对、设备列表、全屏/画中画/声音开关、明暗主题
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

**用视频 App 投屏**：打开 Bilibili / 爱奇艺 / 腾讯视频等 App，点播放页的「投屏」按钮，在设备列表里选择 **MaoShare 投屏接收端**，即可把视频投过来。App 会自动发现同一局域网里的 MaoShare（DLNA/UPnP，SSDP 端口 1900，控制端口 17892）。部分 App 的片源有防盗链限制，若无法播放可改用网页投屏。

> 桌面浏览器（Chrome / Edge / Safari / Firefox）支持共享整个屏幕；多数手机浏览器不开放系统级屏幕采集，因此提供了摄像头和本地视频两种方式作为替代。

## 端口与协议

| 端口 | 绑定 | 用途 |
|---|---|---|
| 17890 | 127.0.0.1 | 接收端 WebView 的 HTTP / WebSocket 信令 |
| 17891 | 0.0.0.0 | 发送端网页、二维码、HTTPS / WSS 信令 |
| 17892 | 0.0.0.0 | DLNA/UPnP HTTP 控制、媒体代理 |
| 1900 | 0.0.0.0 (UDP) | SSDP 设备发现 |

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
