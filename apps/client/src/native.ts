// In the app (not the website), pages behave like a native app rather than a
// web page: the system font and arrow cursor (see `.native` in styles.css),
// and no browser context menu, reload, print, find or zoom.

const inApp = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

if (inApp) {
  document.documentElement.classList.add('native');

  const editable = (t: EventTarget | null) =>
    t instanceof Element && !!t.closest('input, textarea, [contenteditable="true"], .selectable');

  // Text fields keep their menu (cut, copy, paste); nothing else has one.
  window.addEventListener('contextmenu', (e) => {
    if (!editable(e.target)) e.preventDefault();
  });

  if (import.meta.env.PROD) {
    const blocked = new Set(['r', 'p', 'f', 'g', 'u', 'j', '=', '+', '-', '0']);
    window.addEventListener(
      'keydown',
      (e) => {
        const mod = e.metaKey || e.ctrlKey;
        if (e.key === 'F5' || e.key === 'F7' || (mod && blocked.has(e.key.toLowerCase()))) e.preventDefault();
      },
      true,
    );
  }

  // Ctrl + wheel zooms a web view; an app does not.
  window.addEventListener(
    'wheel',
    (e) => {
      if (e.ctrlKey) e.preventDefault();
    },
    { passive: false },
  );

  // Pictures and icons are not dragged out as files or links.
  window.addEventListener('dragstart', (e) => {
    const t = e.target;
    if (t instanceof HTMLImageElement || t instanceof SVGElement || t instanceof HTMLAnchorElement) e.preventDefault();
  });
}

export {};
