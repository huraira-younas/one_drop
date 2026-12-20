// Scanning another device's QR code on a phone. The camera runs behind the
// page, so while it does the page turns see-through except for a frame and
// a Cancel button.

import { useEffect } from 'react';
import { createPortal } from 'react-dom';
import { inTauri } from './api';

let active = false;
let cancelled = false;

/** What scanning gave: the text in the code, or why there is none. */
export type ScanResult = { text: string } | { error: string } | null;

/** Opens the camera and waits for a QR code. `null` if the user cancelled.
 *  `onCamera` runs once the camera may start, to draw the overlay. */
export async function scanQr(onCamera: () => void): Promise<ScanResult> {
  if (!inTauri) return { error: 'Scanning works in the One Drop app on a phone.' };
  const scanner = await import('@tauri-apps/plugin-barcode-scanner');
  let allowed = await scanner.checkPermissions();
  if (allowed !== 'granted') allowed = await scanner.requestPermissions();
  if (allowed !== 'granted') {
    return { error: 'Allow One Drop to use the camera in Settings, then try again.' };
  }
  onCamera();
  document.documentElement.classList.add('scanning');
  active = true;
  cancelled = false;
  try {
    const found = await scanner.scan({ windowed: true, formats: [scanner.Format.QRCode] });
    return { text: found.content };
  } catch {
    return cancelled ? null : { error: 'The camera could not start.' };
  } finally {
    active = false;
    document.documentElement.classList.remove('scanning');
  }
}

export async function cancelScan() {
  if (!inTauri || !active) return;
  cancelled = true;
  const { cancel } = await import('@tauri-apps/plugin-barcode-scanner');
  await cancel().catch(() => {});
}

/** The frame and Cancel button drawn over the camera while scanning. */
export function ScanOverlay() {
  useEffect(() => {
    // Leaving the screen any other way must not leave the camera on.
    return () => void cancelScan();
  }, []);
  return createPortal(
    <div className="scan-overlay" role="dialog" aria-label="Scan a QR code">
      <p className="scan-hint">Point the camera at the QR code on the other device</p>
      <div className="scan-frame" aria-hidden="true" />
      <button className="btn scan-cancel" onClick={() => void cancelScan()}>
        Cancel
      </button>
    </div>,
    document.body,
  );
}
