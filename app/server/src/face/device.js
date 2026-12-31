/* This device on the Updates page: whether it can be told, turning it on (Web Push), and which
   entry of the list it is. The server knows a device by the address its browser's push service
   gave it. The page only has the SHA-256 of that address, so the browser finds itself by it.

   The script subscribes, fills the form of the page and sends it. It loads nothing itself. */
(() => {
  'use strict';

  const block = document.getElementById('devices');
  if (!block) return;
  const form = block.querySelector('[data-turn-on]');
  const button = form.querySelector('button');
  const line = block.querySelector('[data-why]');

  const say = text => { line.textContent = text; line.hidden = !text; };

  /* `Chrome on Windows`: what the list calls this device. */
  function name() {
    const has = re => re.test(navigator.userAgent);
    const pad = has(/iPad/) || (has(/Macintosh/) && navigator.maxTouchPoints > 1);
    const browser = has(/Edg/) ? 'Edge' : has(/OPR\//) ? 'Opera' : has(/SamsungBrowser/) ? 'Samsung Internet'
      : has(/Firefox|FxiOS/) ? 'Firefox' : has(/Chrome|CriOS/) ? 'Chrome' : has(/Safari/) ? 'Safari' : 'Browser';
    const on = pad ? 'iPad' : has(/iPhone/) ? 'iPhone' : has(/Android/) ? 'Android' : has(/Windows/) ? 'Windows'
      : has(/CrOS/) ? 'ChromeOS' : has(/Macintosh/) ? 'Mac' : has(/Linux/) ? 'Linux' : '';
    return on ? `${browser} on ${on}` : browser;
  }

  /* Why this browser can be told nothing, or '' when it can. */
  function why() {
    if (!window.isSecureContext) return 'Notifications need an https address.';
    if ('serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window) {
      return Notification.permission === 'denied'
        ? 'Blocked in this browser. Allow notifications for this site, then reload the page.' : '';
    }
    const apple = /iPhone|iPad|iPod/.test(navigator.userAgent)
      || (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);
    const installed = navigator.standalone === true || matchMedia('(display-mode: standalone)').matches;
    return apple && !installed
      ? 'To turn this device on, tap Share, then Add to Home Screen, and open Requests from there.'
      : 'This browser cannot receive notifications.';
  }

  const bytes = text => Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
  const same = (a, b) => !!a && a.byteLength === b.length && new Uint8Array(a).every((x, i) => x === b[i]);
  const subscription = async () => (await navigator.serviceWorker.getRegistration('/'))?.pushManager.getSubscription();

  async function markOf(endpoint) {
    const sum = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(endpoint));
    return [...new Uint8Array(sum)].map(b => b.toString(16).padStart(2, '0')).join('');
  }

  /* This device's entry of the list, when it has one. */
  async function mine() {
    const sub = await subscription().catch(() => null);
    if (!sub) return null;
    const mark = await markOf(sub.endpoint);
    return [...block.querySelectorAll('[data-mark]')].find(li => li.dataset.mark === mark) || null;
  }

  async function subscribe() {
    const key = bytes(block.dataset.key);
    await navigator.serviceWorker.register('/sw.js', { updateViaCache: 'none' });
    const reg = await navigator.serviceWorker.ready;
    let sub = await reg.pushManager.getSubscription();
    // Made for another installation's key: its messages would be refused.
    if (sub && !same(sub.options?.applicationServerKey, key)) {
      await sub.unsubscribe();
      sub = null;
    }
    return sub || reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
  }

  /* The question comes first: a browser asks only in answer to a click. */
  form.addEventListener('submit', async e => {
    e.preventDefault();
    if (button.disabled) return;
    button.disabled = true;
    say('');
    try {
      const answer = await Notification.requestPermission();
      if (answer !== 'granted') {
        if (answer === 'denied') { form.hidden = true; say(why()); }
        return;
      }
      const { endpoint, keys } = (await subscribe()).toJSON();
      form.elements.namedItem('name').value = name();
      form.elements.namedItem('endpoint').value = endpoint;
      form.elements.namedItem('p256dh').value = keys.p256dh;
      form.elements.namedItem('auth').value = keys.auth;
      form.submit();
    } catch (err) {
      say(`This device could not be turned on. ${err?.message || ''}`.trim());
    } finally {
      button.disabled = false;
    }
  });

  (async () => {
    const no = why();
    const here = no ? null : await mine();
    if (here) {
      here.querySelector('[data-here]').hidden = false;
      // Off here ends the browser's own subscription too.
      here.querySelector('form').addEventListener('submit', async e => {
        if (e.submitter?.value !== 'off') return;
        e.preventDefault();
        const off = document.createElement('input');
        Object.assign(off, { type: 'hidden', name: 'action', value: 'off' });
        e.target.append(off);
        try { await (await subscription())?.unsubscribe(); } catch { /* its push service forgets it in time */ }
        e.target.submit();
      });
    } else if (no) say(no);
    form.hidden = !!no || !!here;
  })();
})();
