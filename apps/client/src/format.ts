import type { DeviceKind, Item, Os, Peer } from './types';

export function bytes(n: number): string {
  if (n >= 1024 ** 3) return (n / 1024 ** 3).toFixed(1) + ' GB';
  if (n >= 10 * 1024 ** 2) return Math.round(n / 1024 ** 2) + ' MB';
  if (n >= 1024 ** 2) return (n / 1024 ** 2).toFixed(1) + ' MB';
  if (n >= 1024) return Math.round(n / 1024) + ' KB';
  return n + ' B';
}

export function speed(bps: number): string {
  if (bps <= 0) return '–';
  return bytes(bps) + '/s';
}

export function eta(item: Item): string | null {
  if (item.speed <= 0 || item.totalBytes <= 0) return null;
  const s = Math.max(1, Math.round((item.totalBytes - item.doneBytes) / item.speed));
  if (s < 60) return s + ' s left';
  if (s < 3600) return Math.round(s / 60) + ' min left';
  return (s / 3600).toFixed(1) + ' h left';
}

export function pct(item: Item): number {
  if (item.totalBytes <= 0) return item.status === 'done' ? 100 : 0;
  return Math.min(100, (item.doneBytes / item.totalBytes) * 100);
}

export function when(ms: number): string {
  const d = new Date(ms);
  const now = new Date();
  const diff = now.getTime() - ms;
  if (diff < 60e3) return 'Just now';
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  if (d.toDateString() === now.toDateString()) return 'Today ' + time;
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return 'Yesterday ' + time;
  return d.toLocaleDateString([], { day: 'numeric', month: 'short' });
}

/** "Windows PC", "iPhone", "Mac" and so on. */
export function model(os: Os, kind: DeviceKind | string): string {
  if (kind === 'web') return 'Web browser';
  const base: Record<Os, string> = {
    macos: 'Mac',
    windows: 'Windows PC',
    linux: 'Linux',
    android: kind === 'mobile' ? 'Android phone' : 'Android',
    ios: 'iPhone',
    other: 'Device',
  };
  return base[os] + (kind === 'cli' ? ' · terminal' : '');
}

export function thisDevice(os: Os, kind: DeviceKind): string {
  if (kind === 'mobile') return 'This phone';
  return os === 'macos' ? 'This Mac' : 'This computer';
}

export type IconName =
  | 'desktop'
  | 'laptop'
  | 'phone'
  | 'web'
  | 'terminal'
  | 'file'
  | 'folder'
  | 'files'
  | 'text';

export function deviceIcon(p: Pick<Peer, 'os' | 'kind'>): IconName {
  if (p.kind === 'mobile') return 'phone';
  if (p.kind === 'web') return 'web';
  if (p.kind === 'cli') return 'terminal';
  return p.os === 'macos' ? 'laptop' : 'desktop';
}

export function sizeLabel(item: Item): string {
  if (item.kind === 'text') return 'Text';
  const size = item.totalBytes > 0 ? bytes(item.totalBytes) : 'Size pending';
  return item.count > 1 ? `${size} · ${item.count.toLocaleString()} files` : size;
}

export function label(item: Item): string {
  return item.kind === 'text' ? `“${item.name}”` : item.name;
}

/** One line on what a live transfer is doing. */
export function statusLine(item: Item): string {
  const peer = item.peerName;
  switch (item.status) {
    case 'connecting':
      return `Reaching ${peer}…`;
    case 'asking':
      if (item.confirm) return `Check that ${peer} shows ${item.code}`;
      return item.code ? `Waiting for ${peer} to accept · code ${item.code}` : `Waiting for ${peer} to accept`;
    case 'waiting':
      return 'Waiting for you to accept';
    case 'active':
      return eta(item) ?? (item.dir === 'out' ? 'Sending' : 'Receiving');
    case 'paused':
      return 'Paused';
    case 'interrupted':
      return item.error ?? 'Interrupted';
    case 'failed':
      return item.error ?? 'Failed';
    case 'done':
      if (item.kind === 'text') return item.dir === 'out' ? 'Sent' : 'Received';
      return item.dir === 'out' ? 'Delivered' : 'Saved';
    case 'declined':
      return item.error ?? 'Declined';
    case 'cancelled':
      return item.error ?? 'Cancelled';
  }
}

/** "Quiet Owl", "Quiet Owl and Red Panda", "A, B and C", or "4 devices". */
export function names(peers: { name: string }[]): string {
  const n = peers.map((p) => p.name);
  if (n.length > 3) return `${n.length} devices`;
  if (n.length <= 1) return n[0] ?? '';
  return `${n.slice(0, -1).join(', ')} and ${n[n.length - 1]}`;
}

/** What to tell the user after sending to one or more devices. */
export function sentLine(results: { peerId: string; error?: string }[], peers: Peer[], verb = 'Sending to'): string {
  const name = (id: string) => peers.find((p) => p.id === id)?.name ?? 'a device';
  const ok = results.filter((r) => !r.error).map((r) => ({ name: name(r.peerId) }));
  const failed = results.filter((r) => r.error);
  const line = `${verb} ${names(ok)}`;
  if (!failed.length) return line;
  return `${line}. ${name(failed[0].peerId)}: ${failed[0].error}${failed.length > 1 ? ` (and ${failed.length - 1} more)` : ''}`;
}
