/* This device: whether Singularr sends it notices, and turning them on and off (Web Push).

   A device is a notification channel of the type `push`. Its browser gives it an address and keys,
   which go to the server and are never shown again. The browser finds its own channel in the list
   by the mark: the SHA-256 of its address.

   MQ.device = { state(channels) -> { name, on, channel, why, blocked }, turnOn(), turnOff(channel),
                 mine(channel), install } */
(() => {
  'use strict';

  const KEY = '/notifications/devices/key';
  let mark = null;
  let offer = null;

  /* `Chrome on Windows`: what a list of devices calls this one until it is renamed. */
  function name() {
    const ua = navigator.userAgent;
    const has = re => re.test(ua);
    const pad = has(/iPad/) || (has(/Macintosh/) && navigator.maxTouchPoints > 1);
    const browser = has(/Edg/) ? 'Edge' : has(/OPR\//) ? 'Opera' : has(/SamsungBrowser/) ? 'Samsung Internet'
      : has(/Firefox|FxiOS/) ? 'Firefox' : has(/Chrome|CriOS/) ? 'Chrome' : has(/Safari/) ? 'Safari' : 'Browser';
    const on = pad ? 'iPad' : has(/iPhone/) ? 'iPhone' : has(/Android/) ? 'Android' : has(/Windows/) ? 'Windows'
      : has(/CrOS/) ? 'ChromeOS' : has(/Macintosh/) ? 'Mac' : has(/Linux/) ? 'Linux' : '';
    return on ? `${browser} on ${on}` : browser;
  }

  const apple = () => /iPhone|iPad|iPod/.test(navigator.userAgent) || (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);
  const installed = () => navigator.standalone === true || matchMedia('(display-mode: standalone)').matches;

  /* Why this browser can receive nothing, or '' when it can. */
  function why() {
    if (!window.isSecureContext) return 'Notifications need an https address';
    if ('serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window) return '';
    if (apple() && !installed()) return 'Tap Share, then Add to Home Screen, and open Singularr from there';
    return 'This browser cannot receive notifications';
  }

  const bytes = text => Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
  const same = (a, b) => !!a && a.byteLength === b.length && new Uint8Array(a).every((x, i) => x === b[i]);

  async function markOf(endpoint) {
    const sum = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(endpoint));
    return [...new Uint8Array(sum)].map(b => b.toString(16).padStart(2, '0')).join('');
  }

  const subscription = async () => (await navigator.serviceWorker.getRegistration())?.pushManager.getSubscription();
  const mine = channel => !!mark && channel?.type === 'push' && channel.settings?.mark === mark;

  async function state(channels) {
    const here = { name: name(), on: false, channel: null, why: why(), blocked: false };
    if (here.why) return here;
    if (Notification.permission === 'denied') {
      return { ...here, blocked: true, why: 'Blocked in this browser. Allow notifications for this site, then reload' };
    }
    try {
      const sub = await subscription();
      mark = sub ? await markOf(sub.endpoint) : null;
    } catch { mark = null; }
    here.channel = (channels || []).find(mine) || null;
    here.on = !!here.channel?.enabled;
    return here;
  }

  /* Ask, subscribe, tell the server. The question comes first: a browser asks only in answer to a
     click. Answers '' when it is on, null when the question was closed, or why it is not. */
  async function turnOn() {
    const answer = await Notification.requestPermission();
    if (answer !== 'granted') return answer === 'denied' ? 'Blocked in this browser' : null;
    const given = await MQ.send('GET', KEY);
    if (!given.ok || !given.data?.publicKey) return given.data?.detail || 'No answer';
    const key = bytes(given.data.publicKey);
    let sub;
    try {
      await navigator.serviceWorker.register('sw.js', { updateViaCache: 'none' });
      const reg = await navigator.serviceWorker.ready;
      sub = await reg.pushManager.getSubscription();
      // Made for another installation's key: its messages would be refused.
      if (sub && !same(sub.options?.applicationServerKey, key)) {
        await sub.unsubscribe();
        sub = null;
      }
      sub ||= await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
    } catch (e) {
      return String(e?.message || e);
    }
    const { endpoint, keys } = sub.toJSON();
    const r = await MQ.send('POST', '/notifications/devices', { endpoint, keys, name: name(), origin: location.origin });
    if (r.ok) return '';
    await sub.unsubscribe().catch(() => {});
    return Object.values(r.data?.errors || {})[0] || r.data?.detail || 'No answer';
  }

  /* The browser's own end. The server's end is its channel, deleted as any other. */
  async function forget() {
    try { await (await subscription())?.unsubscribe(); } catch { /* the push service forgets it on its own */ }
    mark = null;
  }

  async function turnOff(channel) {
    const r = await MQ.send('DELETE', `/notifications/channels/${encodeURIComponent(channel.id)}`);
    if (!r.ok && r.status !== 404) return r.data?.detail || 'No answer';
    await forget();
    return '';
  }

  /* A browser that can install Singularr as an app says so once, some time after the page loads. */
  addEventListener('beforeinstallprompt', e => {
    e.preventDefault();
    offer = e;
    dispatchEvent(new Event('mq:installable'));
  });
  const install = {
    offered: () => !!offer,
    async ask() {
      const e = offer; offer = null;
      await e?.prompt();
    },
  };

  MQ.device = { state, turnOn, turnOff, forget, mine, install };
})();
