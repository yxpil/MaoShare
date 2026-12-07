/* MaoShare 接收端界面与设置 */
(() => {
  const $ = (id) => document.getElementById(id);
  const els = {
    chipUrl: $('chipUrl'), urlChip: $('urlChip'), copyChip: $('copyChip'),
    lanUrl: $('lanUrl'), copyUrl: $('copyUrl'), qr: $('qr'),
    stage: $('stage'), video: $('screen'), stageEmpty: $('stageEmpty'),
    stageTools: $('stageTools'), badge: $('stageBadge'), badgeText: $('stageBadgeText'),
    stageSub: $('stageSub'), sourceName: $('sourceName'), resolution: $('resolution'),
    deviceList: $('deviceList'), deviceCount: $('deviceCount'),
    statusDot: $('statusDot'), statusText: $('statusText'), footerPorts: $('footerPorts'),
    serviceSwitch: $('serviceSwitch'), audioSwitch: $('audioSwitch'), fullscreenSwitch: $('fullscreenSwitch'),
    addressSelect: $('addressSelect'), deviceName: $('deviceName'), themeSeg: $('themeSeg'), themeBtn: $('themeBtn'),
  };

  let status = null;
  let senders = [];
  let activeSender = null;
  let audioEnabled = false;
  let autoFullscreen = localStorage.getItem('maoshare.autoFullscreen') !== '0';
  let themePref = localStorage.getItem('maoshare.theme') || 'auto';
  let lastDlnaSeq = 0;
  let dlnaActive = false;
  let dlnaVolume = 60;

  function invoke(cmd, args = {}) {
    const internals = window.__TAURI_INTERNALS__;
    if (internals && typeof internals.invoke === 'function') return internals.invoke(cmd, args);
    if (window.__TAURI__ && typeof window.__TAURI__.invoke === 'function') return window.__TAURI__.invoke(cmd, args);
    return Promise.reject(new Error('当前不是 Tauri 环境'));
  }

  function winCmd(name, extra = {}) {
    return invoke('plugin:window|' + name, { label: 'main', ...extra });
  }

  async function enterFullscreen() {
    if (els.stage.requestFullscreen) {
      try { await els.stage.requestFullscreen(); return; } catch {}
    }
    try { await winCmd('set_fullscreen', { fullscreen: true }); } catch {}
  }

  async function exitFullscreen() {
    try { if (document.fullscreenElement) await document.exitFullscreen(); } catch {}
    try { await winCmd('set_fullscreen', { fullscreen: false }); } catch {}
  }

  function setStatus(text, kind = '') {
    els.statusText.textContent = text;
    els.statusDot.className = kind;
  }

  function copy(text, btn) {
    const done = () => {
      const old = btn.textContent;
      btn.textContent = '已复制';
      setTimeout(() => { btn.textContent = old; }, 1200);
    };
    if (navigator.clipboard?.writeText) navigator.clipboard.writeText(text).then(done).catch(() => {});
  }

  function refreshQr(localPort) {
    invoke('get_qr_svg').then((svg) => {
      els.qr.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
    }).catch(() => {
      els.qr.src = `http://127.0.0.1:${localPort}/qr.svg?t=${Date.now()}`;
    });
  }

  function refreshStatus() {
    invoke('get_status').then((s) => {
      status = s;
      applyStatus(s);
    }).catch(() => setStatus('桌面服务未连接', 'err'));
  }

  function applyStatus(s) {
    els.chipUrl.textContent = s.url;
    els.lanUrl.textContent = s.url;
    els.urlChip.classList.toggle('on', s.running);
    els.footerPorts.textContent = `本地 ${s.localPort} · 局域网 ${s.lanPort} · DLNA ${s.dlnaPort} · 桌面发送 ${s.desktopSignalPort}`;
    refreshQr(s.localPort);
    els.serviceSwitch.classList.toggle('on', s.running);
    const options = s.addresses && s.addresses.length ? s.addresses : [s.url.replace(/^https?:\/\/|\:\d+$/g, '')];
    els.addressSelect.innerHTML = options.map((ip) => `<option value="${ip}">${ip}</option>`).join('');
    const current = s.url.match(/^https?:\/\/([^:]+)/)?.[1];
    if (current) els.addressSelect.value = current;
    setStatus(
      s.error ? `服务异常：${s.error}` : s.running ? `服务运行中 · ${options.length} 个地址` : '服务已停止',
      s.error ? 'err' : s.running ? 'on' : ''
    );
  }

  function renderDevices() {
    els.deviceCount.textContent = String(senders.length);
    if (!senders.length) {
      els.deviceList.innerHTML = '<div class="device-empty">暂无设备连接</div>';
      return;
    }
    els.deviceList.innerHTML = senders.map((d) => `
      <div class="device"><i></i><span>${escapeHtml(d.name || '未命名设备')}</span>
      <small>${d.id === activeSender ? '投屏中' : '已连接'}</small></div>`).join('');
  }

  function escapeHtml(s) {
    return String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }

  function setStreamActive(active, stream) {
    if (active && dlnaActive) stopDlna();
    els.video.classList.toggle('on', active);
    els.stageEmpty.hidden = active;
    els.stageTools.hidden = !active;
    els.badge.classList.toggle('live', active);
    els.badgeText.textContent = active ? '正在接收' : '待机中';
    els.stageSub.textContent = active ? '画面已连接' : '等待设备连接';
    if (active && stream) {
      els.video.srcObject = stream;
      els.video.muted = !audioEnabled;
      els.video.play().catch(() => {});
      const sender = senders.find((d) => d.id === activeSender);
      els.sourceName.textContent = sender ? sender.name : '投屏设备';
      els.video.onloadedmetadata = () => {
        els.resolution.textContent = `${els.video.videoWidth}×${els.video.videoHeight}`;
      };
      if (autoFullscreen) enterFullscreen();
    } else {
      els.video.pause();
      els.video.srcObject = null;
      els.sourceName.textContent = '—';
      els.resolution.textContent = '—';
      exitFullscreen();
    }
  }

  // DLNA / UPnP 投屏（Bilibili、爱奇艺等 App）
  function stopDlna() {
    dlnaActive = false;
    els.video.pause();
    els.video.removeAttribute('src');
    els.video.load();
    els.video.classList.remove('on');
    els.stageEmpty.hidden = false;
    els.stageTools.hidden = true;
    els.badge.classList.remove('live');
    els.badgeText.textContent = '待机中';
    els.stageSub.textContent = '等待设备连接';
    els.sourceName.textContent = '—';
    els.resolution.textContent = '—';
    exitFullscreen();
  }

  function handleDlna(cmd) {
    if (cmd.action === 'none') return;
    if (cmd.action === 'media') {
      if (!cmd.url) return;
      if (els.video.srcObject) window.MaoReceiver.stop();
      stopDlna();
      dlnaActive = true;
      const port = status?.dlnaPort || 17892;
      const proxy = `http://127.0.0.1:${port}/media?url=${encodeURIComponent(cmd.url)}`;
      els.video.src = proxy;
      els.video.muted = false;
      els.video.volume = dlnaVolume / 100;
      $('toolMute').classList.remove('off');
      els.video.classList.add('on');
      els.stageEmpty.hidden = true;
      els.stageTools.hidden = false;
      els.badge.classList.add('live');
      els.badgeText.textContent = 'DLNA 投屏';
      els.stageSub.textContent = cmd.title || 'DLNA 视频播放中';
      els.sourceName.textContent = cmd.title || 'DLNA 视频';
      els.video.play().catch(() => {
        if (dlnaActive) els.stageSub.textContent = '点击画面播放';
      });
      els.video.onended = () => stopDlna();
      els.video.onerror = () => {
        if (!dlnaActive) return;
        const code = els.video.error?.code;
        const fallback = code === 3 ? '视频解码失败' : '无法加载视频地址';
        invoke('get_dlna_diagnostics').then((info) => {
          if (!dlnaActive) return;
          const reason = info.mediaError || fallback;
          els.stageSub.textContent = reason;
          setStatus('DLNA 播放失败：' + reason, 'err');
        }).catch(() => setStatus('DLNA 播放失败：' + fallback, 'err'));
      };
      els.video.onloadedmetadata = () => {
        els.resolution.textContent = `${els.video.videoWidth}×${els.video.videoHeight}`;
        invoke('report_dlna_position', {
          position: els.video.currentTime,
          duration: Number.isFinite(els.video.duration) ? els.video.duration : 0,
        }).catch(() => {});
      };
      if (autoFullscreen) enterFullscreen();
      return;
    }
    if (!dlnaActive) return;
    if (cmd.action === 'play') els.video.play().catch(() => {});
    else if (cmd.action === 'pause') els.video.pause();
    else if (cmd.action === 'stop') stopDlna();
    else if (cmd.action === 'seek' && Number.isFinite(cmd.seconds)) els.video.currentTime = cmd.seconds;
    else if (cmd.action === 'volume' && cmd.volume != null) {
      dlnaVolume = cmd.volume;
      els.video.volume = dlnaVolume / 100;
    }
  }

  async function pollDlna() {
    try {
      const cmd = await invoke('get_dlna_command');
      if (cmd && cmd.seq > lastDlnaSeq) {
        lastDlnaSeq = cmd.seq;
        handleDlna(cmd);
      }
    } catch {}
  }

  // 主题
  const media = window.matchMedia('(prefers-color-scheme: dark)');
  function applyTheme() {
    const dark = themePref === 'dark' || (themePref === 'auto' && media.matches);
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    els.themeBtn.textContent = dark ? '☀' : '☾';
    els.themeSeg.querySelectorAll('button').forEach((b) => b.classList.toggle('active', b.dataset.theme === themePref));
  }
  media.addEventListener('change', applyTheme);
  els.themeSeg.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-theme]');
    if (!btn) return;
    themePref = btn.dataset.theme;
    localStorage.setItem('maoshare.theme', themePref);
    applyTheme();
  });
  els.themeBtn.addEventListener('click', () => {
    themePref = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
    localStorage.setItem('maoshare.theme', themePref);
    applyTheme();
  });
  applyTheme();

  // 信令事件
  window.MaoReceiver.on('signal', (state) => {
    if (state === 'open') setStatus(status?.running ? `服务运行中 · 接收端已就绪` : '接收端已就绪', 'on');
    else if (state === 'connecting') setStatus('正在连接本地服务…');
    else if (state === 'closed') setStatus('本地信令断开，正在重连…', 'err');
  });
  window.MaoReceiver.on('status', (text) => {
    els.stageSub.textContent = text;
  });
  window.MaoReceiver.on('devices', (msg) => {
    senders = msg.senders || [];
    activeSender = msg.activeSender;
    renderDevices();
  });
  window.MaoReceiver.on('stream', ({ active, stream }) => setStreamActive(active, stream));

  // 接收 / 发送模式切换
  document.querySelector('.mode-nav').addEventListener('click', (e) => {
    const btn = e.target.closest('[data-mode]');
    if (!btn) return;
    const casting = btn.dataset.mode === 'cast';
    document.querySelectorAll('.mode-nav button').forEach((b) => b.classList.toggle('active', b === btn));
    $('receiverMode').hidden = casting;
    $('castMode').hidden = !casting;
    if (casting && document.fullscreenElement) exitFullscreen();
  });

  // 操作
  els.copyUrl.addEventListener('click', () => copy(els.lanUrl.textContent, els.copyUrl));
  els.copyChip.addEventListener('click', () => copy(els.chipUrl.textContent, els.copyChip));
  els.serviceSwitch.addEventListener('click', async () => {
    const enable = !els.serviceSwitch.classList.contains('on');
    try {
      const s = enable ? await invoke('start_server', {}) : await invoke('stop_server', {});
      applyStatus(s);
      setStatus(enable ? '服务已启动' : '服务已停止', enable ? 'on' : '');
      if (enable) window.MaoReceiver.connect(s.localPort);
    } catch (e) {
      setStatus('服务切换失败：' + e, 'err');
    }
  });
  els.audioSwitch.addEventListener('click', () => {
    audioEnabled = !audioEnabled;
    els.audioSwitch.classList.toggle('on', audioEnabled);
    els.video.muted = !audioEnabled;
  });
  els.fullscreenSwitch.classList.toggle('on', autoFullscreen);
  els.fullscreenSwitch.addEventListener('click', () => {
    autoFullscreen = !autoFullscreen;
    els.fullscreenSwitch.classList.toggle('on', autoFullscreen);
    localStorage.setItem('maoshare.autoFullscreen', autoFullscreen ? '1' : '0');
  });
  const savedName = localStorage.getItem('maoshare.deviceName');
  if (savedName) {
    els.deviceName.value = savedName;
    invoke('set_device_name', { name: savedName }).catch(() => {});
  }
  els.deviceName.addEventListener('change', async () => {
    try {
      const name = await invoke('set_device_name', { name: els.deviceName.value });
      els.deviceName.value = name;
      localStorage.setItem('maoshare.deviceName', name);
      setStatus('设备名称已保存', 'on');
    } catch (e) {
      setStatus('设备名称保存失败：' + e, 'err');
    }
  });
  els.addressSelect.addEventListener('change', async () => {
    try {
      const s = await invoke('set_primary_address', { address: els.addressSelect.value });
      applyStatus(s);
    } catch (e) { setStatus('切换地址失败：' + e, 'err'); }
  });
  $('toolFullscreen').addEventListener('click', () => {
    if (document.fullscreenElement) exitFullscreen(); else enterFullscreen();
  });
  $('toolPip').addEventListener('click', () => els.video.requestPictureInPicture?.().catch(() => {}));
  $('toolMute').addEventListener('click', (e) => {
    els.video.muted = !els.video.muted;
    e.currentTarget.classList.toggle('off', els.video.muted);
  });
  $('toolStop').addEventListener('click', () => {
    if (dlnaActive) stopDlna();
    else window.MaoReceiver.stop();
  });
  $('winMin').addEventListener('click', () => winCmd('minimize').catch(() => {}));
  $('winMax').addEventListener('click', () => winCmd('toggle_maximize').catch(() => {}));
  $('winClose').addEventListener('click', () => winCmd('close').catch(() => {}));

  refreshStatus();
  window.MaoReceiver.connect();
  pollDlna();
  setInterval(pollDlna, 400);
  setInterval(() => {
    if (dlnaActive && Number.isFinite(els.video.duration)) {
      invoke('report_dlna_position', {
        position: els.video.currentTime,
        duration: els.video.duration,
      }).catch(() => {});
    }
  }, 2000);
})();
