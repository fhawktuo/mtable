import { useEffect, useState } from 'react';
import { App, Button } from 'antd';
import { errorMessage, http } from '@/api/client';

export async function unsubscribePush() {
  if (import.meta.env.MT_PREVIEW || !('serviceWorker' in navigator) || !('PushManager' in window)) return;
  const reg = await navigator.serviceWorker.getRegistration();
  const current = await reg?.pushManager.getSubscription();
  if (!current) return;
  try { await http.put('/auth/push', { endpoint: current.endpoint, enable: false }); }
  finally { await current.unsubscribe(); }
}

export function WebPush() {
  const [subscribed,setSubscribed] = useState<boolean|null>(null);
  const [busy,setBusy] = useState(false);
  const {message} = App.useApp();
  useEffect(()=>{
    if (import.meta.env.MT_PREVIEW) return;
    if ('serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window)
      void navigator.serviceWorker.getRegistration().then(async r=>{ if(r) setSubscribed(!!await r.pushManager.getSubscription()); }).catch(()=>{});
  },[]);
  const change=async()=>{
    setBusy(true);
    try {
      if (subscribed) await unsubscribePush();
      else {
        const {key} = await http.get<{key:string|null}>('/auth/push');
        if (!key) throw new Error('管理员尚未配置浏览器推送');
        if (await Notification.requestPermission() !== 'granted') throw new Error('浏览器未授权通知');
        const reg = await navigator.serviceWorker.ready;
        const subscription = await reg.pushManager.subscribe({userVisibleOnly:true,applicationServerKey:key});
        try { await http.put('/auth/push',{endpoint:subscription.endpoint,enable:true}); }
        catch (error) { await subscription.unsubscribe(); throw error; }
      }
      setSubscribed(!subscribed);
    } catch(error){message.error(errorMessage(error));}
    finally {setBusy(false);}
  };
  if (import.meta.env.MT_PREVIEW) return <span className="text-xs text-text-3">设备推送需要连接真实服务</span>;
  return subscribed===null ? null : <Button size="small" type="link" loading={busy} onClick={()=>void change()}>{subscribed?'关闭设备推送':'开启设备推送'}</Button>;
}
