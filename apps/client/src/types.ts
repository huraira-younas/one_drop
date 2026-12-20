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
  /** Desktop only: look for a new version now and then. */
  checkUpdates: boolean;
}

export interface Peer {
  id: string;
  name: string;
  os: Os;
  kind: DeviceKind;
  addrs: string[];
  trusted: boolean;
  manual: boolean;
  /** Not trusted, yet named like a trusted device. */
  nameClash: boolean;
}

/** A device connecting to this one; its user may be comparing the code. */
export interface Pairing {
  peerId: string;
  peerName: string;
  code: string;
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
  /** Incoming, while deciding: the start of the sender's fingerprint. */
  peerFingerprint: string | null;
  /** Incoming: the sender is a trusted device. */
  peerTrusted: boolean;
  /** Incoming: a device that is not trusted but uses a trusted one's name. */
  nameClash: boolean;
  /** Outgoing: waiting for this user to check the code on the other screen. */
  confirm: boolean;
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
  pairing: Pairing[];
  /** What another app shared with One Drop, waiting for a device. */
  shared: Shared | null;
  /** The last onedrop:// link the system opened the app with. */
  openedLink?: OpenedLink | null;
}

/** What came of an onedrop:// link (from the camera app, say). */
export interface OpenedLink {
  /** Changes with every link. */
  id: number;
  /** The device it points to, now on the list. */
  peerId: string | null;
  error: string | null;
}

/** Something another app shared with One Drop. */
export interface Shared {
  /** Changes when another share replaces it. */
  id: number;
  /** "photo.jpg", "3 files", "a link" or "a text". */
  label: string;
  /** File names, or the start of the text. */
  lines: string[];
}

/** A newer desktop version on GitHub. */
export interface UpdateInfo {
  version: string;
  current: string;
}

export interface UpdateProgress {
  done: number;
  total: number | null;
}

export interface PairInfo {
  qrPath: string;
  qrSize: number;
  link: string;
  addresses: string[];
}

export const LIVE: Status[] = ['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'];
export const isLive = (item: Item) => LIVE.includes(item.status);
