// Install and notification helpers for the PoPosta web app. Registers the
// service worker and exposes window.popostaPush for the Notifications
// settings (results are JSON strings).
(function () {
  if ('serviceWorker' in navigator && window.isSecureContext) {
    navigator.serviceWorker.register('/sw.js').catch(function () {});
  }
  function bytes(s) {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    var b = atob(s), a = new Uint8Array(b.length);
    for (var i = 0; i < b.length; i++) a[i] = b.charCodeAt(i);
    return a;
  }
  function b64url(buf) {
    var s = '', a = new Uint8Array(buf);
    for (var i = 0; i < a.length; i++) s += String.fromCharCode(a[i]);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  function isIos() {
    var ua = navigator.userAgent;
    return /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1);
  }
  function standalone() {
    return window.matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
  }
  function device() {
    var ua = navigator.userAgent;
    var os = /iPhone/.test(ua) ? 'iPhone' : isIos() ? 'iPad' : /Android/.test(ua) ? 'Android'
      : /Mac/.test(ua) ? 'Mac' : /Windows/.test(ua) ? 'Windows' : /Linux/.test(ua) ? 'Linux' : '';
    var br = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : '';
    if (standalone()) return (os || 'PoPosta') + ' app';
    return [br, os].filter(Boolean).join(' on ') || 'Browser';
  }
  async function current() {
    var reg = await navigator.serviceWorker.getRegistration();
    return reg ? await reg.pushManager.getSubscription() : null;
  }
  window.popostaPush = {
    state: async function () {
      var supported = window.isSecureContext && 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;
      var sub = supported ? await current() : null;
      return JSON.stringify({
        supported: supported,
        secure: window.isSecureContext,
        ios: isIos(),
        standalone: standalone(),
        permission: 'Notification' in window ? Notification.permission : 'unsupported',
        endpoint: sub ? sub.endpoint : null,
        device: device(),
      });
    },
    // Call straight from a tap: iOS asks for permission only then.
    subscribe: async function (key) {
      var perm = await Notification.requestPermission();
      if (perm !== 'granted') {
        throw new Error(perm === 'denied'
          ? 'Notifications are blocked for PoPosta. Allow them in the device or browser settings, then try again.'
          : 'Notifications were not allowed.');
      }
      var reg = await navigator.serviceWorker.register('/sw.js');
      await navigator.serviceWorker.ready;
      var sub = await reg.pushManager.getSubscription();
      // A subscription made for another server key can't be used.
      if (sub && sub.options && sub.options.applicationServerKey && b64url(sub.options.applicationServerKey) !== key) {
        await sub.unsubscribe();
        sub = null;
      }
      if (!sub) sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes(key) });
      var j = sub.toJSON();
      return JSON.stringify({ endpoint: j.endpoint, p256dh: j.keys.p256dh, auth: j.keys.auth, device: device() });
    },
    unsubscribe: async function () {
      var sub = await current();
      if (!sub) return '';
      var e = sub.endpoint;
      await sub.unsubscribe();
      return e;
    },
  };
})();
