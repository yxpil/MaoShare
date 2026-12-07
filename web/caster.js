/* MaoShare 桌面发送端：原生采集主显示器，经 WebRTC 推给另一台 MaoShare。 */
(() => {
  const $ = (id) => document.getElementById(id);
  const canvas = $('castCanvas');
  const ctx = canvas.getContext('2d', { alpha: false });
  const input = $('targetAddress');
  const startBtn = $('castStart');
  const stopBtn = $('castStop');

  let ws = null;
  let pc = null;
  let stream = null;
  let timer = null;
  let receiverId = null;
  let peerId = null;
  let running = false;
  let starting = false;
  const pendingIce = [];
  const outgoingIce = [];

  function invoke(cmd, args = {}) {
    const internals = window.__TAURI_INTERNALS__;
    if (internals?.invoke) return internals.invoke(cmd, args);
    if (window.__TAURI__?.invoke) return window.__TAURI__.invoke(cmd, args);
    return Promise.reject(new Error('当前不是 MaoShare 桌面环境'));
  }

  function notice(text = '') {
    $('castNotice').textContent = text || '首次采集 macOS 会请求“屏幕录制”权限；Linux 需在图形会话中运行。';
  }

  function status(text, state = '') {
    $('castSub').textContent = text;
    $('castBadgeText').textContent = state === 'live' ? '投屏中' : state === 'ready' ? '已连接' : '未连接';
    $('castBadge').className = 'badge' + (state === 'live' ? ' live' : '');
  }

  async function assertRemoteTarget(value) {
    let text = value.trim();
    if (!text) throw new Error('请输入目标电脑的 IP 或投屏地址');
    if (!/^[a-z]+:\/\//i.test(text)) text = 'http://' + text;
    const hostname = new URL(text).hostname.toLowerCase();
    const state = await invoke('get_status');
    const local = [hostname, '127.0.0.1', 'localhost', '::1', ...(state.addresses || [])];
    if (local.some((ip) => String(ip).toLowerCase() === hostname)) {
      throw new Error('不能投屏到当前电脑，请选择另一台设备');
    }
  }

  function normalizeTarget(value) {
    let text = value.trim();
    if (!text) throw new Error('请输入目标电脑的 IP 或投屏地址');
    if (!/^[a-z]+:\/\//i.test(text)) text = 'http://' + text;
    const url = new URL(text);
    if (!url.hostname) throw new Error('目标地址无效');
    return `ws://${url.hostname}:17893/signal?role=sender&name=${encodeURIComponent('MaoShare 电脑 · ' + navigator.platform)}`;
  }

  function send(message) {
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(message));
  }

  function flushIce() {
    while (pendingIce.length) pc?.addIceCandidate(pendingIce.shift()).catch(() => {});
  }

  function flushOutgoingIce() {
    while (outgoingIce.length) send({ type: 'ice', to: peerId, candidate: outgoingIce.shift() });
  }

  function connect(url) {
    return new Promise((resolve, reject) => {
      let settled = false;
      const ok = () => { if (!settled) { settled = true; clearTimeout(timeout); resolve(); } };
      const fail = (error) => { if (!settled) { settled = true; clearTimeout(timeout); reject(error); } };
      ws = new WebSocket(url);
      const timeout = setTimeout(() => {
        ws?.close();
        fail(new Error('连接目标电脑超时，请检查 IP、端口和网络'));
      }, 6000);
      ws.onopen = () => {
        status('正在等待目标接收端…', 'ready');
      };
      ws.onmessage = (event) => {
        let msg;
        try { msg = JSON.parse(event.data); } catch { return; }
        if (msg.type === 'welcome') {
          // 等待 devices 消息中的接收端 ID 后再开始
        } else if (msg.type === 'devices') {
          receiverId = msg.receiverId || null;
          if (receiverId) {
            status('目标接收端已就绪', 'ready');
            ok();
          } else status('目标电脑未打开接收端', '');
        } else if (msg.type === 'answer' && pc) {
          if (msg.from) peerId = msg.from;
          pc.setRemoteDescription(msg.sdp || msg.description)
            .then(() => { flushIce(); flushOutgoingIce(); })
            .catch((e) => notice('协商失败：' + e.message));
        } else if (msg.type === 'ice' && pc) {
          if (msg.from && !peerId) peerId = msg.from;
          if (!msg.candidate) return;
          if (pc.remoteDescription) pc.addIceCandidate(msg.candidate).catch(() => {});
          else pendingIce.push(msg.candidate);
        } else if (msg.type === 'bye' || msg.type === 'reject') {
          notice(msg.reason || '目标电脑已停止接收');
          stop();
        }
      };
      ws.onerror = () => {};
      ws.onclose = () => {
        clearTimeout(timeout);
        if (running) {
          notice('与目标电脑的连接已断开');
          stop();
        } else {
          fail(new Error('无法连接目标电脑，请确认对方 MaoShare 已打开且在同一局域网'));
        }
      };
    });
  }

  async function nextFrame() {
    if (!running) return;
    try {
      const dataUrl = await invoke('capture_screen_frame');
      const image = new Image();
      image.src = dataUrl;
      await image.decode();
      if (!running) return;
      if (canvas.width !== image.naturalWidth || canvas.height !== image.naturalHeight) {
        canvas.width = image.naturalWidth;
        canvas.height = image.naturalHeight;
        $('castResolution').textContent = `${image.naturalWidth}×${image.naturalHeight} · 约 10 FPS`;
      }
      ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
    } catch (e) {
      notice(e.message || '屏幕采集失败');
      status('采集失败', '');
      stop();
      return;
    }
    timer = setTimeout(nextFrame, 90);
  }

  async function start() {
    if (running || starting) return;
    starting = true;
    startBtn.disabled = true;
    notice('正在连接目标电脑…');
    try {
      await assertRemoteTarget(input.value);
      const url = normalizeTarget(input.value);
      localStorage.setItem('maoshare.castTarget', input.value.trim());
      await connect(url);
      if (!receiverId) throw new Error('目标接收端未就绪，请在目标电脑打开 MaoShare');
      const first = await invoke('capture_screen_frame');
      const image = new Image();
      image.src = first;
      await image.decode();
      canvas.width = image.naturalWidth;
      canvas.height = image.naturalHeight;
      ctx.drawImage(image, 0, 0);
      $('castResolution').textContent = `${image.naturalWidth}×${image.naturalHeight} · 约 10 FPS`;
      $('castEmpty').hidden = true;
      document.querySelector('.caster-stage').classList.add('on');

      stream = canvas.captureStream(10);
      running = true;
      pc = new RTCPeerConnection({ iceServers: [{ urls: 'stun:stun.l.google.com:19302' }] });
      pc.onicecandidate = (e) => {
        if (!e.candidate) return;
        if (peerId) send({ type: 'ice', to: peerId, candidate: e.candidate });
        else outgoingIce.push(e.candidate);
      };
      pc.onconnectionstatechange = () => {
        if (pc?.connectionState === 'connected') status('画面传输中', 'live');
        if (pc?.connectionState === 'failed') {
          notice('连接失败，请重新开始');
          stop();
        }
      };
      stream.getTracks().forEach((track) => pc.addTrack(track, stream));
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      send({ type: 'offer', to: receiverId, sdp: pc.localDescription });
      status('正在建立连接…', 'ready');
      startBtn.hidden = true;
      stopBtn.hidden = false;
      nextFrame();
    } catch (e) {
      notice(e.message || '开始投屏失败');
      stop();
    } finally {
      starting = false;
      startBtn.disabled = false;
    }
  }

  function stop() {
    running = false;
    if (timer) clearTimeout(timer);
    timer = null;
    if (peerId) send({ type: 'stop', to: peerId });
    stream?.getTracks().forEach((track) => track.stop());
    if (pc) { pc.onconnectionstatechange = null; pc.close(); }
    stream = null;
    pc = null;
    peerId = null;
    receiverId = null;
    pendingIce.length = 0;
    outgoingIce.length = 0;
    if (ws) { ws.onclose = null; ws.close(); }
    ws = null;
    startBtn.hidden = false;
    stopBtn.hidden = true;
    document.querySelector('.caster-stage').classList.remove('on');
    $('castEmpty').hidden = false;
    status('输入另一台 MaoShare 的地址后开始投屏');
  }

  $('castScan').addEventListener('click', async () => {
    const button = $('castScan');
    const select = $('castDevices');
    button.disabled = true;
    button.textContent = '正在扫描…';
    notice('正在扫描同一局域网内的 MaoShare…');
    try {
      const devices = await invoke('scan_maoshare_devices');
      select.innerHTML = '';
      if (!devices.length) {
        select.hidden = true;
        notice('没有发现设备，请确认目标电脑已打开 MaoShare，且双方在同一局域网');
        return;
      }
      devices.forEach((device, index) => {
        const option = document.createElement('option');
        option.value = `${device.ip}:${device.port || 17893}`;
        option.textContent = `${device.name || 'MaoShare 电脑'} · ${device.ip}`;
        option.selected = index === 0;
        select.appendChild(option);
      });
      select.hidden = false;
      input.value = select.value;
      notice(`发现 ${devices.length} 台设备，已选择第一台`);
    } catch (e) {
      notice('扫描失败：' + (e.message || e));
    } finally {
      button.disabled = false;
      button.textContent = '重新扫描';
    }
  });
  $('castDevices').addEventListener('change', (e) => { input.value = e.target.value; });

  const dlnaDevices = {};
  let dlnaScanning = false;
  async function scanDlnaDevices() {
    if (dlnaScanning) return;
    dlnaScanning = true;
    const button = $('dlnaScan');
    const select = $('dlnaDevices');
    button.disabled = true;
    button.textContent = '扫描中…';
    $('dlnaNotice').textContent = '正在通过所有局域网网卡扫描 DLNA 设备，约需 4 秒…';
    try {
      const devices = await invoke('scan_dlna_renderers');
      select.innerHTML = '';
      Object.keys(dlnaDevices).forEach((key) => delete dlnaDevices[key]);
      if (!devices.length) {
        select.add(new Option('没有发现 DLNA 设备', ''));
        $('dlnaNotice').textContent = '未发现设备。请确认机顶盒/电视已开启 DLNA、与电脑同一局域网，且路由器未开启 AP 隔离；也可稍后重新扫描。';
        return;
      }
      devices.forEach((device, index) => {
        const value = String(index);
        dlnaDevices[value] = device;
        select.add(new Option(`${device.name} · ${device.location.replace(/^https?:\/\//, '').split('/')[0]}`, value));
      });
      select.value = '0';
      $('dlnaNotice').textContent = `发现 ${devices.length} 台 DLNA 设备`;
    } catch (e) {
      $('dlnaNotice').textContent = '扫描失败：' + (e.message || e);
    } finally {
      dlnaScanning = false;
      button.disabled = false;
      button.textContent = '重新扫描';
    }
  }
  $('dlnaScan').addEventListener('click', scanDlnaDevices);
  document.querySelector('.mode-nav').addEventListener('click', (event) => {
    if (event.target.closest('[data-mode="cast"]') && !Object.keys(dlnaDevices).length) {
      setTimeout(scanDlnaDevices, 150);
    }
  });
  $('dlnaCast').addEventListener('click', async () => {
    const device = dlnaDevices[$('dlnaDevices').value];
    if (!device) { $('dlnaNotice').textContent = '请先扫描并选择 DLNA 设备'; return; }
    const mediaUrl = $('dlnaMediaUrl').value.trim();
    if (!mediaUrl) { $('dlnaNotice').textContent = '请输入机顶盒可访问的视频地址'; return; }
    $('dlnaCast').disabled = true;
    $('dlnaNotice').textContent = '正在推送…';
    try {
      await invoke('cast_to_dlna', {
        control: device.control,
        mediaUrl,
        title: 'MaoShare 视频',
      });
      $('dlnaNotice').textContent = '已发送播放指令，请在机顶盒上查看';
    } catch (e) {
      $('dlnaNotice').textContent = '推送失败：' + (e.message || e);
    } finally {
      $('dlnaCast').disabled = false;
    }
  });

  input.value = localStorage.getItem('maoshare.castTarget') || '';
  startBtn.addEventListener('click', start);
  stopBtn.addEventListener('click', stop);
  window.addEventListener('beforeunload', stop);
  window.MaoCaster = { start, stop };
})();
