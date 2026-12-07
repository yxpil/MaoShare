/* MaoShare 接收端信令 + WebRTC：接收任意浏览器的投屏流 */
window.MaoReceiver = (() => {
  let ws = null;
  let myId = null;
  let pc = null;
  let activeSender = null;
  let retry = 0;
  let port = 17890;
  const pendingIce = [];
  const handlers = {};

  function on(event, fn) { handlers[event] = fn; }
  function emit(event, data) { handlers[event] && handlers[event](data); }

  function send(msg) {
    if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
  }

  function connect(localPort) {
    port = localPort || port;
    const url = `ws://127.0.0.1:${port}/signal?role=receiver&name=${encodeURIComponent('这台电脑')}`;
    if (ws) { try { ws.close(); } catch {} }
    try { ws = new WebSocket(url); } catch (e) { scheduleReconnect(); return; }

    emit('signal', 'connecting');
    ws.onopen = () => { retry = 0; };
    ws.onclose = () => {
      myId = null;
      closePeer();
      emit('signal', 'closed');
      scheduleReconnect();
    };
    ws.onerror = () => {};
    ws.onmessage = (e) => {
      let msg;
      try { msg = JSON.parse(e.data); } catch { return; }
      switch (msg.type) {
        case 'welcome':
          myId = msg.id;
          emit('signal', 'open');
          break;
        case 'devices':
          emit('devices', msg);
          break;
        case 'stream_started':
          emit('status', '设备正在接入…');
          break;
        case 'offer':
          acceptOffer(msg).catch((err) => emit('status', '接收失败：' + err.message));
          break;
        case 'ice':
          if (msg.candidate && pc && pc.remoteDescription) {
            pc.addIceCandidate(msg.candidate).catch(() => {});
          } else if (msg.candidate) {
            pendingIce.push(msg.candidate);
          }
          break;
        case 'stop':
          if (!activeSender || msg.from === activeSender) {
            closePeer(false);
            emit('stream', { active: false });
            emit('status', '等待设备连接');
          }
          break;
        case 'stream_stopped':
        case 'bye':
          if (!activeSender || msg.from === activeSender) {
            closePeer();
            emit('stream', { active: false });
            emit('status', '等待设备连接');
          }
          break;
      }
    };
  }

  function scheduleReconnect() {
    retry += 1;
    setTimeout(() => connect(port), Math.min(400 * retry, 3000));
  }

  async function acceptOffer(msg) {
    closePeer(false);
    pendingIce.length = 0;
    activeSender = msg.from;
    pc = new RTCPeerConnection({
      iceServers: [{ urls: 'stun:stun.l.google.com:19302' }],
    });

    pc.onicecandidate = (e) => {
      if (e.candidate && activeSender) {
        send({ type: 'ice', to: activeSender, candidate: e.candidate });
      }
    };
    pc.ontrack = (e) => {
      const stream = e.streams[0] || new MediaStream([e.track]);
      emit('stream', { active: true, stream });
    };
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'connected') emit('status', '画面传输中');
      else if (pc.connectionState === 'failed') {
        closePeer();
        emit('stream', { active: false });
        emit('status', '连接中断，等待重连');
      }
    };

    await pc.setRemoteDescription(msg.sdp || msg.description);
    while (pendingIce.length) {
      pc.addIceCandidate(pendingIce.shift()).catch(() => {});
    }
    const answer = await pc.createAnswer();
    await pc.setLocalDescription(answer);
    send({ type: 'answer', to: activeSender, sdp: pc.localDescription });
    emit('status', '正在建立画面…');
  }

  function closePeer(notify = true) {
    if (notify && activeSender) send({ type: 'stop', to: activeSender });
    if (pc) { pc.onconnectionstatechange = null; pc.close(); pc = null; }
    activeSender = null;
    pendingIce.length = 0;
  }

  function stop() {
    closePeer(true);
    emit('stream', { active: false });
    emit('status', '等待设备连接');
  }

  return { on, connect, stop, send };
})();
