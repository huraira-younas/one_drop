// Mirrors apps/client/src-tauri/src/model.rs. Keep the two in step.

export type Appearance = 'system' | 'light' | 'dark';
export type Visibility = 'everyone' | 'trusted' | 'hidden';
export type Os = 'macos' | 'windows' | 'linux' | 'android' | 'ios' | 'other';
export type DeviceKind = 'desktop' | 'mobile' | 'web' | 'cli';

export type Status =
  | 'connecting'
  | 'asking'
  | 'waiting'
  | 'active'
  | 'paused'
  | 'interrupted'
  | 'failed'
  | 'done'
  | 'declined'
  | 'cancelled';

export interface Me {
  id: string;
  name: string;
  os: Os;
  kind: DeviceKind;
  fingerprint: string;
  addresses: string[];
  version: string;
}

export interface TrustedDevice {
  id: string;
  name: string;
  os: string;
  kind: string;
}

export interface SettingsView {
  name: string;
  appearance: Appearance;
  visibility: Visibility;
  autoAccept: boolean;
  saveDir: string;
  trusted: TrustedDevice[];
}

export interface Peer {
  id: string;
  name: string;
  os: Os;
  kind: DeviceKind;
  addrs: string[];
  trusted: boolean;
  manual: boolean;
}

export interface Item {
  id: string;
  dir: 'out' | 'in';
  kind: 'file' | 'folder' | 'files' | 'text';
  name: string;
  count: number;
  text: string | null;
  peerId: string;
  peerName: string;
  totalBytes: number;
  doneBytes: number;
  resumedBytes: number;
  speed: number;
  status: Status;
  error: string | null;
  code: string | null;
  at: number;
}

export interface NetworkView {
  listening: boolean;
  discovery: boolean;
  /** macOS is not letting One Drop reach the local network. */
  localNetworkBlocked: boolean;
  problem: string | null;
}

export interface Snapshot {
  me: Me;
  settings: SettingsView;
  peers: Peer[];
  items: Item[];
  network: NetworkView;
}

export interface PairInfo {
  qrPath: string;
  qrSize: number;
  link: string;
  addresses: string[];
}

export const LIVE: Status[] = ['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'];
export const isLive = (item: Item) => LIVE.includes(item.status);
