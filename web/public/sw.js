const CACHE = 'mtable-shell-1';
const assets = ['/icon.svg','/icon-192.png','/icon-512.png','/manifest.webmanifest','/offline.html'];
self.addEventListener('install', event => event.waitUntil(caches.open(CACHE).then(c=>c.addAll(assets))));
self.addEventListener('activate', event => event.waitUntil(caches.keys().then(keys=>Promise.all(
  keys.filter(k=>k.startsWith('mtable-shell-') && k!==CACHE).map(k=>caches.delete(k))))));
self.addEventListener('fetch', event => {
  const {request} = event;
  const url = new URL(request.url);
  if (request.method!=='GET' || url.origin!==location.origin || url.pathname.startsWith('/api/')) return;
  if (request.mode==='navigate') event.respondWith(fetch(request).catch(()=>caches.match('/offline.html')));
  else if (assets.includes(url.pathname)) event.respondWith(caches.match(request).then(r=>r || fetch(request)));
});
self.addEventListener('push', event=>event.waitUntil(self.registration.showNotification('mtable',{
  body:'你有新的站内通知，登录后查看',icon:'/icon.svg',tag:'mtable-unread'
})));
self.addEventListener('notificationclick', event=>{
  event.notification.close();
  event.waitUntil(self.clients.openWindow('/'));
});
