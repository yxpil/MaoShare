/* MaoShare 发送端：浏览器采集屏幕 / 摄像头 / 本地视频，通过 WebSocket 信令 WebRTC 推流 */
(() => {
  const $ = (id) => document.getElementById(id);
  const els = {
    statusPill: $('statusPill'), statusText: $('statusText'),
    tabs: $('sourceTabs'), preview: $('preview'), previewEmpty: $('previewEmpty'),
    previewHint: $('previewHint'), liveTag: $('liveTag'), fileInput: $('fileInput'),
    startBtn: $('startBtn'), stopBtn: $('stopBtn'), notice: $('notice'),
  };

  let ws = null;
  let myId = null;
  let peerId = null;
  let receiverCount = 0;
  let receiverId = null;
  let pc = null;
  let stream = null;
  let fileUrl = null;
  let source = 'screen';
  let starting = false;
  let retry = 0;
  let wakeLock = null;
  const pendingIce = [];
  const outgoingIce = [];

  function deviceName() {
    const ua = navigator.userAgent;
    const os = /iPhone|iPad/i.test(ua) ? 'iPhone/iPad'
      : /Android/i.test(ua) ? 'Android'
      : /Mac OS X/i.test(ua) ? 'Mac'
      : /Windows/i.test(ua) ? 'Windows' : '其它设备';
    const browser = /Edg\//.test(ua) ? 'Edge' : /Chrome\//.test(ua) ? 'Chrome'
      : /Safari\//.test(ua) ? 'Safari' : /Firefox\//.test(ua) ? 'Firefox' : '浏览器';
    return `${os} · ${browser}`;
  }

  function setStatus(text, cls = '') {
    els.statusText.textContent = text;
    els.statusPill.className = 'pill status ' + cls;
  }

  function showNotice(text) {
    els.notice.textContent = text || '';
    els.notice.hidden = !text;
  }

  async function requestWakeLock() {
    if (!navigator.wakeLock || wakeLock) return;
    try {
      wakeLock = await navigator.wakeLock.request('screen');
      wakeLock.addEventListener('release', () => { wakeLock = null; });
    } catch {}
  }

  function releaseWakeLock() {
    if (wakeLock) { try { wakeLock.release(); } catch {} wakeLock = null; }
  }

  function setupMediaSession() {
    if (!('mediaSession' in navigator)) return;
    try {
      navigator.mediaSession.metadata = new MediaMetadata({
        title: 'MaoShare 投屏中', artist: '保持此页面在前台以继续投屏', album: 'MaoShare',
      });
      navigator.mediaSession.playbackState = 'playing';
    } catch {}
  }

  async function renegotiate() {
    if (!pc || !stream || !peerId) return;
    try {
      const offer = await pc.createOffer({ iceRestart: true });
      await pc.setLocalDescription(offer);
      send({ type: 'offer', to: receiverId || peerId, sdp: pc.localDescription });
      setStatus('正在恢复连接…');
    } catch {}
  }

  function updateButtons() {
    const live = !!stream;
    els.startBtn.hidden = live;
    els.stopBtn.hidden = !live;
    els.startBtn.disabled = starting || receiverCount === 0;
    els.startBtn.textContent = receiverCount === 0 ? '等待接收端…' : '开始投屏';
    els.liveTag.hidden = !live;
    els.previewEmpty.hidden = live;
    els.preview.classList.toggle('on', live);
  }

  function connect() {
    const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${scheme}//${location.host}/signal?role=sender&name=${encodeURIComponent(deviceName())}`;
    try {
      ws = new WebSocket(url);
    } catch (e) {
      setStatus('连接失败');
      scheduleReconnect();
      return;
    }
    setStatus(receiverCount ? '接收端已就绪' : '正在连接…', receiverCount ? 'ready' : '');

    ws.onopen = () => { retry = 0; };
    ws.onclose = () => {
      myId = null;
      stopLocalOnly();
      setStatus('连接已断开，正在重连…');
      scheduleReconnect();
    };
    ws.onerror = () => {};
    ws.onmessage = (event) => {
      let msg;
      try { msg = JSON.parse(event.data); } catch { return; }
      if (msg.type === 'welcome') {
        myId = msg.id;
      } else if (msg.type === 'devices') {
        receiverCount = msg.receiverCount || 0;
        receiverId = msg.receiverId || null;
        setStatus(receiverCount ? '接收端已就绪' : '等待接收端打开', receiverCount ? 'ready' : '');
        updateButtons();
      } else if (msg.type === 'answer' && pc) {
        if (msg.from) peerId = msg.from;
        pc.setRemoteDescription(msg.sdp || msg.description)
          .then(() => { flushIce(); flushOutgoingIce(); })
          .catch((e) => showNotice('协商失败：' + e.message));
      } else if (msg.type === 'ice' && pc) {
        const candidate = msg.candidate;
        if (!candidate) return;
        if (msg.from && !peerId) peerId = msg.from;
        if (pc.remoteDescription) pc.addIceCandidate(candidate).catch(() => {});
        else pendingIce.push(candidate);
      } else if (msg.type === 'bye' || msg.type === 'reject') {
        showNotice('接收端已停止接收，投屏已结束');
        stopLocalOnly();
      }
    };
  }

  function scheduleReconnect() {
    updateButtons();
    retry += 1;
    setTimeout(connect, Math.min(1000 * retry, 5000));
  }

  function send(msg) {
    if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
  }

  function flushIce() {
    while (pendingIce.length) {
      const candidate = pendingIce.shift();
      pc.addIceCandidate(candidate).catch(() => {});
    }
  }

  function flushOutgoingIce() {
    while (outgoingIce.length) send({ type: 'ice', to: peerId, candidate: outgoingIce.shift() });
  }

  async function getStream() {
    if (source === 'screen') {
      if (!navigator.mediaDevices?.getDisplayMedia) {
        throw new Error('当前浏览器不支持共享屏幕，请换用摄像头或视频文件');
      }
      const s = await navigator.mediaDevices.getDisplayMedia({
        video: { frameRate: { ideal: 30 }, width: { ideal: 1920 } }, audio: true,
      });
      s.getVideoTracks()[0]?.addEventListener('ended', () => {
        if (stream === s) { showNotice('屏幕共享已结束'); stopLocalOnly(); }
      });
      return s;
    }
    if (source === 'camera') {
      if (!navigator.mediaDevices?.getUserMedia) throw new Error('当前浏览器不支持摄像头采集');
      return navigator.mediaDevices.getUserMedia({
        video: { facingMode: 'user', width: { ideal: 1280 }, height: { ideal: 720 } }, audio: true,
      });
    }
    // 本地视频：canvas/video captureStream，兼容不支持屏幕采集的手机浏览器
    fileUrl = URL.createObjectURL(els.fileInput.files[0]);
    const video = document.createElement('video');
    video.src = fileUrl;
    video.loop = true;
    video.playsInline = true;
    video.muted = true;
    video.autoplay = true;
    await new Promise((resolve, reject) => {
      video.onloadeddata = resolve;
      video.onerror = () => reject(new Error('视频文件无法播放'));
    });
    await video.play();
    video.style.display = 'none';
    document.body.appendChild(video);
    const s = video.captureStream(30);
    s.__videoEl = video;
    return s;
  }

  async function start() {
    if (starting || stream || !ws || ws.readyState !== WebSocket.OPEN) return;
    if (receiverCount === 0) { showNotice('还没有接收端在线，请先在电脑上打开 MaoShare'); return; }
    starting = true;
    showNotice('');
    try {
      stream = await getStream();
      peerId = null;
      pendingIce.length = 0;
      outgoingIce.length = 0;
      pc = new RTCPeerConnection({
        iceServers: [{ urls: 'stun:stun.l.google.com:19302' }],
      });
      pc.onicecandidate = (e) => {
        if (!e.candidate) return;
        if (peerId) send({ type: 'ice', to: peerId, candidate: e.candidate });
        else outgoingIce.push(e.candidate);
      };
      pc.onconnectionstatechange = () => {
        if (pc.connectionState === 'connected') setStatus('画面传输中', 'live');
        if (pc.connectionState === 'failed') {
          showNotice('连接失败，请重新投屏');
          stopLocalOnly();
        }
      };
      stream.getTracks().forEach((track) => pc.addTrack(track, stream));
      els.preview.srcObject = stream;
      await els.preview.play().catch(() => {});
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      send({ type: 'offer', to: receiverId, sdp: pc.localDescription });
      setStatus('正在建立连接…');
      requestWakeLock();
      setupMediaSession();
      updateButtons();
    } catch (e) {
      if (e.name === 'NotAllowedError') showNotice('已取消授权。需要允许共享才能投屏。');
      else showNotice(e.message || '开始投屏失败');
      stopLocalOnly();
    } finally {
      starting = false;
      updateButtons();
    }
  }

  function stopLocalOnly() {
    releaseWakeLock();
    if (stream) {
      stream.getTracks().forEach((t) => t.stop());
      if (stream.__videoEl) { stream.__videoEl.remove(); URL.revokeObjectURL(fileUrl); }
    }
    if (pc) { pc.onconnectionstatechange = null; pc.close(); }
    stream = null;
    pc = null;
    peerId = null;
    els.preview.srcObject = null;
    els.preview.classList.remove('on');
    updateButtons();
  }

  function stop() {
    if (peerId) send({ type: 'stop', to: peerId });
    stopLocalOnly();
    setStatus(receiverCount ? '接收端已就绪' : '等待接收端打开', receiverCount ? 'ready' : '');
  }

  els.tabs.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-source]');
    if (!btn || stream) return;
    source = btn.dataset.source;
    els.tabs.querySelectorAll('.seg').forEach((b) => b.classList.toggle('active', b === btn));
    els.previewHint.textContent = { screen: '准备分享屏幕', camera: '准备打开摄像头', file: '准备选择视频文件' }[source];
    if (source === 'file') els.fileInput.click();
    showNotice('');
  });

  els.fileInput.addEventListener('change', () => {
    if (!els.fileInput.files.length) {
      source = 'screen';
      els.tabs.querySelectorAll('.seg').forEach((b) => b.classList.toggle('active', b.dataset.source === 'screen'));
    }
  });

  els.startBtn.addEventListener('click', start);
  els.stopBtn.addEventListener('click', stop);
  window.addEventListener('beforeunload', stopLocalOnly);
  document.addEventListener('visibilitychange', () => {
    if (!stream) return;
    if (document.visibilityState === 'hidden') {
      showNotice('页面已切到后台。iPhone 系统会暂停摄像头与投屏，请返回此页面。');
    } else {
      requestWakeLock();
      const ended = stream.getTracks().some((t) => t.readyState === 'ended');
      if (ended) {
        showNotice('投屏被系统暂停，请重新点击「开始投屏」');
        stopLocalOnly();
      } else if (pc && pc.connectionState !== 'connected') {
        renegotiate();
      } else {
        showNotice('');
      }
    }
  });

  updateButtons();
  connect();
})();
