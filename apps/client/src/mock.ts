// A pretend engine for the browser preview. It only imitates the real one:
// devices and transfers are made up, and progress is simulated.

import type { Item, Peer, Snapshot, Status, UpdateProgress } from './types';

type Sub = (s: Snapshot) => void;

const MB = 1024 * 1024;

export function createMock() {
  const now = Date.now();
  // Add ?phone to the address to preview the app as it looks on a phone.
  const phone = new URLSearchParams(location.search).has('phone');
  const peers: Peer[] = [
    { id: 'fox', name: 'Blue Fox', os: 'windows', kind: 'desktop', addrs: ['192.168.1.14:47820'], trusted: true, manual: false, nameClash: false },
    { id: 'lynx', name: 'Bold Lynx', os: 'android', kind: 'mobile', addrs: ['192.168.1.22:47820'], trusted: false, manual: false, nameClash: false },
    { id: 'owl', name: 'Quiet Owl', os: 'ios', kind: 'mobile', addrs: ['192.168.1.31:47820'], trusted: true, manual: false, nameClash: false },
    { id: 'panda', name: 'Red Panda', os: 'linux', kind: 'desktop', addrs: ['192.168.1.40:47820'], trusted: false, manual: false, nameClash: false },
  ];
  const item = (p: Partial<Item> & Pick<Item, 'id' | 'name' | 'peerId' | 'status'>): Item => ({
    dir: 'out',
    kind: 'file',
    count: 1,
    text: null,
    peerName: peers.find((x) => x.id === p.peerId)?.name ?? p.peerId,
    totalBytes: 0,
    doneBytes: 0,
    resumedBytes: 0,
    speed: 0,
    error: null,
    code: null,
    at: now,
    peerFingerprint: null,
    peerTrusted: false,
    nameClash: false,
    confirm: false,
    ...p,
  });
  const snap: Snapshot = {
    me: {
      id: 'me',
      name: 'Calm Heron',
      os: phone ? 'ios' : 'macos',
      kind: phone ? 'mobile' : 'desktop',
      fingerprint: '41B9 6CCE 9A29 082C',
      addresses: ['192.168.1.8:47820'],
      version: '0.1.0',
    },
    settings: {
      name: 'Calm Heron',
      appearance: 'system',
      visibility: 'everyone',
      autoAccept: true,
      checkUpdates: true,
      saveDir: '~/Downloads/One Drop',
      trusted: [
        { id: 'fox', name: 'Blue Fox', os: 'windows', kind: 'desktop' },
        { id: 'owl', name: 'Quiet Owl', os: 'ios', kind: 'mobile' },
      ],
    },
    peers,
    items: [
      item({ id: 't1', name: 'trip-2026.mp4', peerId: 'fox', status: 'active', totalBytes: 2458 * MB, doneBytes: 1220 * MB, speed: 38 * MB }),
      item({ id: 't8', name: 'Lecture recordings', kind: 'folder', count: 24, dir: 'in', peerId: 'owl', status: 'active', totalBytes: 3400 * MB, doneBytes: 600 * MB, speed: 31 * MB }),
      item({ id: 't2', name: 'Photos from Hunza', kind: 'folder', count: 148, dir: 'in', peerId: 'lynx', status: 'waiting', totalBytes: 1126 * MB, code: '157 447', peerFingerprint: '8F3A 61C2 0B9E 47D5' }),
      item({ id: 't3', name: 'build-logs', kind: 'folder', count: 2041, peerId: 'panda', status: 'interrupted', totalBytes: 412 * MB, doneBytes: 152 * MB, error: 'The connection to Red Panda dropped' }),
      item({ id: 't4', name: 'Sending the photos now', kind: 'text', text: 'Sending the photos now', dir: 'in', peerId: 'lynx', status: 'done', at: now - 40 * 60e3 }),
      item({ id: 't5', name: 'design-handoff.zip', peerId: 'panda', status: 'done', totalBytes: 860 * MB, doneBytes: 860 * MB, at: now - 3 * 3600e3 }),
      item({ id: 't6', name: 'report-q4.pdf', dir: 'in', peerId: 'owl', status: 'done', totalBytes: 3.2 * MB, doneBytes: 3.2 * MB, at: now - 4 * 3600e3 }),
      item({ id: 't7', name: 'invoice-nov.pdf', peerId: 'owl', status: 'declined', totalBytes: 1.1 * MB, at: now - 26 * 3600e3 }),
    ],
    // Add ?pairing to the address to see a device comparing codes.
    pairing: new URLSearchParams(location.search).has('pairing')
      ? [{ peerId: 'panda', peerName: 'Red Panda', code: '640 218' }]
      : [],
    // Add ?share to the address to see a file shared from another app.
    shared: new URLSearchParams(location.search).has('share')
      ? { id: 1, label: '3 files', lines: ['IMG_2041.jpg', 'IMG_2042.jpg', 'Trip notes.pdf'] }
      : null,
    // Add ?link to the address to see the app opened by an onedrop:// link.
    openedLink: new URLSearchParams(location.search).has('link') ? { id: 1, peerId: 'owl', error: null } : null,
    // Add ?blocked to the address to see the local network warning.
    network: {
      listening: true,
      discovery: true,
      localNetworkBlocked: new URLSearchParams(location.search).has('blocked'),
      problem: null,
    },
  };

  const subs = new Set<Sub>();
  const progress = new Set<(p: UpdateProgress) => void>();
  const emit = () => {
    const copy = structuredClone(snap);
    subs.forEach((s) => s(copy));
  };
  const find = (id: string) => {
    const it = snap.items.find((i) => i.id === id);
    if (!it) throw 'No such transfer';
    return it;
  };
  const set = (it: Item, status: Status) => {
    it.status = status;
    it.at = Date.now();
  };
  let next = 100;
  const newItem = (peerId: string, p: Partial<Item>) => {
    const peer = peers.find((x) => x.id === peerId);
    if (!peer) throw 'That device is not around any more';
    // A device not sent to before: the user compares the code first.
    const confirm = !peer.trusted && !checked.has(peerId);
    const it = item({ id: 'n' + next++, name: 'file', peerId, status: 'asking', code: '208 913', confirm, ...p });
    snap.items.unshift(it);
    if (!confirm) proceed(it);
    return it.id;
  };
  const checked = new Set<string>();
  const proceed = (it: Item) =>
    setTimeout(() => {
      if (it.status === 'asking') {
        set(it, it.kind === 'text' ? 'done' : 'active');
        it.code = null;
        it.speed = 70 * MB;
        emit();
      }
    }, 1500);

  // A device that comes and goes, to show devices appearing and leaving.
  const otter: Peer = { id: 'otter', name: 'Swift Otter', os: 'macos', kind: 'desktop', addrs: ['192.168.1.52:47820'], trusted: false, manual: false, nameClash: false };
  const toggleOtter = () => {
    const i = peers.indexOf(otter);
    if (i >= 0) peers.splice(i, 1);
    else peers.push(otter);
    emit();
  };
  setTimeout(() => {
    toggleOtter();
    setInterval(toggleOtter, 6000);
  }, 2500);

  setInterval(() => {
    let changed = false;
    for (const it of snap.items) {
      if (it.status !== 'active') continue;
      it.doneBytes = Math.min(it.totalBytes, it.doneBytes + it.speed * 0.25);
      if (it.doneBytes >= it.totalBytes) {
        set(it, 'done');
        it.speed = 0;
      }
      changed = true;
    }
    if (changed) emit();
  }, 250);

  const handlers: Record<string, (a: Record<string, any>) => unknown> = {
    get_state: () => structuredClone(snap),
    pick_and_send: ({ peerIds, folder }) => ({
      results: (peerIds as string[]).map((peerId) => ({
        peerId,
        id: folder
          ? newItem(peerId, { name: 'Wedding photos', kind: 'folder', count: 326, totalBytes: 2150 * MB })
          : newItem(peerId, { name: 'holiday-video.mov', totalBytes: 1843 * MB }),
        error: null,
      })),
      paths: [],
      text: null,
    }),
    send_paths: ({ peerId, paths }) =>
      newItem(peerId, { name: String(paths[0]).split('/').pop(), totalBytes: 120 * MB }),
    send_shared: ({ peerIds, id }) => {
      const shared = snap.shared;
      if (!shared || shared.id !== id) throw 'Something else was just shared. Check it, then pick a device again.';
      const name = shared.label;
      snap.shared = null;
      const results = (peerIds as string[]).map((peerId) => ({ peerId, id: newItem(peerId, { name, totalBytes: 4 * MB }), error: null }));
      return { results, paths: [], text: null };
    },
    drop_shared: () => {
      snap.shared = null;
    },
    send_text: ({ peerId, text }) => {
      if (!String(text).trim()) throw 'Type something to send';
      return newItem(peerId, { name: text, text, kind: 'text', count: 0 });
    },
    respond_offer: ({ id, accept, trust }) => {
      const it = find(id);
      it.code = null;
      set(it, accept ? 'active' : 'declined');
      it.speed = 68 * MB;
      if (trust && !snap.settings.trusted.some((t) => t.id === it.peerId)) {
        snap.settings.trusted.push({ id: it.peerId, name: it.peerName, os: 'android', kind: 'mobile' });
      }
    },
    confirm_code: ({ id, ok }) => {
      const it = find(id);
      it.confirm = false;
      if (ok) {
        checked.add(it.peerId);
        proceed(it);
      } else {
        set(it, 'cancelled');
        it.code = null;
      }
    },
    pause_transfer: ({ id }) => set(find(id), 'paused'),
    resume_transfer: ({ id }) => {
      const it = find(id);
      set(it, 'active');
      it.speed = 60 * MB;
      it.error = null;
    },
    cancel_transfer: ({ id }) => {
      const it = find(id);
      set(it, it.status === 'waiting' ? 'declined' : 'cancelled');
    },
    remove_item: ({ id }) => {
      snap.items = snap.items.filter((i) => i.id !== id);
    },
    clear_history: () => {
      snap.items = snap.items.filter((i) => ['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'].includes(i.status));
    },
    open_item: () => true,
    reveal_item: () => {},
    copy_text: ({ id }) => navigator.clipboard?.writeText(find(id).text ?? ''),
    set_name: ({ name }) => {
      snap.settings.name = snap.me.name = String(name).trim() || 'Calm Heron';
    },
    set_appearance: ({ appearance }) => {
      snap.settings.appearance = appearance;
    },
    set_visibility: ({ visibility }) => {
      snap.settings.visibility = visibility;
    },
    set_auto_accept: ({ on }) => {
      snap.settings.autoAccept = on;
    },
    open_release_notes: () => window.open('https://github.com/huraira-younas/one_drop/releases/latest', '_blank'),
    set_check_updates: ({ on }) => {
      snap.settings.checkUpdates = on;
    },
    // A pretend release, so the update banner can be designed here.
    check_update: () => new Promise((ok) => setTimeout(() => ok({ version: '0.2.0', current: snap.me.version }), 600)),
    install_update: () =>
      new Promise((_, fail) => {
        const total = 12 * MB;
        let done = 0;
        const tick = setInterval(() => {
          done = Math.min(total, done + 0.6 * MB);
          progress.forEach((cb) => cb({ done, total }));
          if (done >= total) {
            clearInterval(tick);
            fail('The browser preview cannot install updates.');
          }
        }, 120);
      }),
    choose_save_dir: () => false,
    untrust: ({ id }) => {
      snap.settings.trusted = snap.settings.trusted.filter((t) => t.id !== id);
    },
    // Pretend the user turns access on in Settings a moment later.
    open_network_settings: () => {
      setTimeout(() => {
        snap.network.localNetworkBlocked = false;
        emit();
      }, 2500);
    },
    pair_info: () => ({
      qrPath: 'M0 0h7v7h-7zM1 1h5v5h-5zM2 2h3v3h-3zM14 0h7v7h-7zM15 1h5v5h-5zM16 2h3v3h-3zM0 14h7v7h-7zM1 15h5v5h-5zM2 16h3v3h-3zM9 9h3v3h-3z',
      qrSize: 21,
      link: 'onedrop://192.168.1.8:47820?fp=41b9',
      addresses: ['192.168.1.8:47820'],
    }),
    add_address: ({ address }) => {
      const id = 'manual:' + address;
      if (!peers.some((p) => p.id === id)) {
        peers.push({ id, name: String(address), os: 'other', kind: 'desktop', addrs: [address], trusted: false, manual: true, nameClash: false });
      }
      return id;
    },
  };

  return {
    async call(cmd: string, args: Record<string, unknown>) {
      const h = handlers[cmd];
      if (!h) throw `Unknown command ${cmd}`;
      const out = h(args);
      emit();
      return out;
    },
    subscribe(cb: Sub) {
      subs.add(cb);
      return () => subs.delete(cb);
    },
    onProgress(cb: (p: UpdateProgress) => void) {
      progress.add(cb);
      return () => progress.delete(cb);
    },
  };
}
